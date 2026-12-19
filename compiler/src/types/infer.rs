// ===============================================================================
// BUILDLANG TYPE SYSTEM - TYPE INFERENCE
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! Type inference engine.
//!
//! This module implements bidirectional type inference for expressions.
//! It combines inference (synthesizing types) with checking (verifying against expected types).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use crate::ast::{self, AssignOp, BinOp, ExprKind, Literal as AstLiteral, UnaryOp};
use crate::lexer::{source_text_for_id, Delimiter, SourceFile, SourceId, Span, Token, TokenKind};
use crate::units;

use super::context::{ScopeKind, TypeContext, TypeDefKind};
use super::error::*;
use super::traits::{BuiltinTraits, TraitEnv, TraitResolver};
use super::ty::*;
use super::unify::Unifier;

/// Default binding mode for match ergonomics (RFC 2005). When a structural
/// pattern is matched against a reference type, the reference is peeled and the
/// mode weakens from `Move` toward `Ref`/`RefMut`, so identifier leaves bind by
/// reference instead of by value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PatBindMode {
    Move,
    Ref,
    RefMut,
}

impl PatBindMode {
    /// Weaken the mode after peeling one reference layer of mutability `m`.
    /// `Ref` is sticky: once a shared reference is peeled, a later `&mut` layer
    /// still binds shared. A `&` layer downgrades an existing `RefMut` to `Ref`.
    fn weaken(self, m: Mutability) -> PatBindMode {
        match (self, m) {
            (PatBindMode::Ref, _) => PatBindMode::Ref,
            (_, Mutability::Immutable) => PatBindMode::Ref,
            (_, Mutability::Mutable) => PatBindMode::RefMut,
        }
    }

    /// Apply the mode to a bound leaf type: `Move` binds by value, `Ref`/`RefMut`
    /// wrap the type in a shared/mutable reference.
    fn apply_to(self, ty: &Ty) -> Ty {
        match self {
            PatBindMode::Move => ty.clone(),
            PatBindMode::Ref => Ty::reference(None, Mutability::Immutable, ty.clone()),
            PatBindMode::RefMut => Ty::reference(None, Mutability::Mutable, ty.clone()),
        }
    }
}

fn is_unsupported_explicit_integer_arithmetic_method(method_name: &str) -> bool {
    matches!(
        method_name,
        "wrapping_div"
            | "wrapping_rem"
            | "wrapping_neg"
            | "wrapping_abs"
            | "wrapping_shl"
            | "wrapping_shr"
            | "saturating_div"
            | "saturating_neg"
            | "saturating_abs"
            | "saturating_pow"
            | "checked_div"
            | "checked_rem"
            | "checked_neg"
            | "checked_abs"
            | "checked_shl"
            | "checked_shr"
            | "checked_pow"
            | "overflowing_add"
            | "overflowing_sub"
            | "overflowing_mul"
            | "overflowing_div"
            | "overflowing_rem"
            | "overflowing_neg"
            | "overflowing_abs"
            | "overflowing_shl"
            | "overflowing_shr"
            | "overflowing_pow"
    )
}

fn supported_explicit_integer_arithmetic_method_returns_option(method_name: &str) -> Option<bool> {
    match method_name {
        "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "saturating_add" | "saturating_sub"
        | "saturating_mul" => Some(false),
        "checked_add" | "checked_sub" | "checked_mul" => Some(true),
        _ => None,
    }
}

/// Well-known type definition IDs for built-in types.
#[derive(Debug, Clone, Copy)]
pub struct WellKnownTypes {
    /// Range<T>
    pub range: Option<DefId>,
    /// RangeInclusive<T>
    pub range_inclusive: Option<DefId>,
    /// RangeFull
    pub range_full: Option<DefId>,
    /// RangeFrom<T>
    pub range_from: Option<DefId>,
    /// RangeTo<T>
    pub range_to: Option<DefId>,
    /// Option<T>
    pub option: Option<DefId>,
    /// Result<T, E>
    pub result: Option<DefId>,
}

impl Default for WellKnownTypes {
    fn default() -> Self {
        Self {
            range: None,
            range_inclusive: None,
            range_full: None,
            range_from: None,
            range_to: None,
            option: None,
            result: None,
        }
    }
}

/// The type inference engine.
pub struct TypeInfer<'ctx> {
    /// The type context.
    ctx: &'ctx mut TypeContext,
    /// The unifier for type constraints.
    unifier: Unifier,
    /// Collected errors.
    errors: Vec<TypeErrorWithSpan>,
    resume_tails: Option<Vec<crate::lexer::Span>>,
    /// The expected return type of the current function.
    return_ty: Option<Ty>,
    /// Trait environment for resolution.
    trait_env: Option<Arc<TraitEnv>>,
    /// Built-in trait IDs.
    builtin_traits: Option<Arc<BuiltinTraits>>,
    /// Well-known type definitions.
    well_known_types: WellKnownTypes,
    /// Effect context for tracking algebraic effects.
    effect_ctx: super::effects::EffectContext,
    /// The current function's accumulated effect row.
    current_effects: super::effects::EffectRow,
    /// Capability effects mapped to the ambient call names that triggered them.
    capability_sources: BTreeMap<String, BTreeSet<String>>,
    /// Capability effects mapped to effectful callees that propagated them.
    propagated_effect_sources: BTreeMap<String, BTreeSet<String>>,
    /// Scoped local aliases for call-source evidence.
    source_bindings: Vec<BTreeMap<String, Vec<String>>>,
    /// Source evidence visible at each explicit `break` from the current loop.
    loop_break_source_frames: Vec<BreakSourceFrame>,
    /// Active loop frames for break-value type inference: `(label, break_value_tys)`.
    /// Each entry is `None` for a plain `break;` or `Some(ty)` for `break expr;`.
    /// A `loop` with no breaks targeting it has type `!`.
    loop_break_type_frames: Vec<(Option<String>, Vec<Option<Ty>>)>,
    /// Whether any explicit `return` statement was found.
    has_return: bool,
    /// Unannotated `let NAME = ...` bindings and their type variables, for
    /// `record_inferred_local_ints` (issue #159).
    unannotated_lets: Vec<(Span, Ty)>,
    /// Borrow tracking state for the current function body.
    borrow_state: super::ty::BorrowState,
    /// Source text used to recover identifier names from macro token spans.
    source_text: Option<Arc<str>>,
    /// Source ID associated with `source_text`.
    source_id: Option<SourceId>,
    /// Per-binding linear-resource state for `#[linear]`-typed locals/params
    /// (no-cloning / no-double-spend / resource-handle tracking).
    linear_slots: HashMap<String, LinearSlot>,
    /// Enclosing `unsafe` blocks, plus one inside an `unsafe fn`. An operation
    /// that trusts a raw pointer (`slice::from_raw_parts`) needs it above 0.
    unsafe_depth: u32,
    /// Active borrow-context depth. When `> 0`, a use of a value is a borrow
    /// (`&x`) and must NOT consume a linear value; when `0`, it is a move.
    borrow_depth: u32,
    /// Set while the operand of a unary `-` is inferred and that operand is an
    /// integer literal: `-128_i8` is the minimum of `i8`, although `128` alone
    /// does not fit.
    negated_literal: bool,
    /// Number of enclosing loop scopes. Consuming a linear value declared
    /// outside the current loop is a potential double-use (the loop may repeat).
    loop_depth: u32,
    /// Parallel marker stack: whether each pushed scope is a loop, so the
    /// scope-pop path can keep `loop_depth` balanced.
    linear_loop_markers: Vec<bool>,
    /// Per-scope record of linear slots shadowed by inner bindings: name ->
    /// the slot value that existed before the inner binding (None if absent).
    /// On scope exit these are restored, so an inner shadow cannot revive or
    /// alter the outer binding's consumed state.
    linear_shadow_stack: Vec<HashMap<String, Option<LinearSlot>>>,
    /// Loop labels currently in scope, innermost last. One entry per enclosing
    /// loop; `None` for an unlabeled loop. `break 'x` / `continue 'x` must find
    /// `'x` here, so an undefined label is rejected at `check` rather than
    /// slipping through to codegen.
    loop_label_stack: Vec<Option<String>>,
    /// Source files rebuilt from the source registry to re-parse macro
    /// arguments, one per source id.
    macro_sources: HashMap<SourceId, Arc<SourceFile>>,
}

/// Tracking state for a single `#[linear]`-typed binding.
#[derive(Debug, Clone)]
struct LinearSlot {
    status: LinearStatus,
    /// `loop_depth` in effect where this binding was introduced.
    decl_loop_depth: u32,
}

/// Whether a linear binding is still usable or has been consumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinearStatus {
    Live,
    Consumed,
}

struct BreakSourceFrame {
    visible_scope_count: usize,
    snapshots: Vec<Vec<BTreeMap<String, Vec<String>>>>,
}

impl BreakSourceFrame {
    fn new(visible_scope_count: usize) -> Self {
        Self {
            visible_scope_count,
            snapshots: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConstInteger {
    Signed(i128),
    Unsigned(u128),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConstIntegerEval {
    Value(ConstInteger),
    Overflow { op: String },
    LiteralOutOfRange { literal: String },
    NonConst,
}

impl ConstIntegerEval {
    fn value(self) -> Option<ConstInteger> {
        match self {
            ConstIntegerEval::Value(value) => Some(value),
            _ => None,
        }
    }
}

/// Extract variant names covered by a single pattern.
///
/// Returns `"*"` for wildcard / catch-all patterns (bare ident, `_`).
/// Returns the variant name for path-like patterns (`Some(x)`, `None`).
/// Extract the enum name from a variant pattern.
/// `Color::Red` → `"Color"`, `Shape::Circle(r)` → `"Shape"`.
/// Check if a statement references a variable by name (for NLL dead borrow detection).
fn stmt_mentions_var(stmt: &ast::Stmt, var_name: &str) -> bool {
    match &stmt.kind {
        ast::StmtKind::Expr(expr) | ast::StmtKind::Semi(expr) => expr_mentions_var(expr, var_name),
        ast::StmtKind::Local(local) => {
            if let Some(init) = &local.init {
                expr_mentions_var(&init.expr, var_name)
            } else {
                false
            }
        }
        ast::StmtKind::Item(_) => false,
        ast::StmtKind::Empty => false,
        // Macros may reference any variable - conservatively assume they do.
        // This prevents NLL from releasing borrows too early when a macro
        // like println!("{}", *r) uses a borrowed variable.
        ast::StmtKind::Macro { .. } => true,
    }
}

/// Recursively check if an expression references a variable by name.
fn expr_mentions_var(expr: &ast::Expr, var_name: &str) -> bool {
    match &expr.kind {
        ExprKind::Ident(ident) => ident.name.as_ref() == var_name,
        ExprKind::Unary { expr: inner, .. } => expr_mentions_var(inner, var_name),
        ExprKind::Binary { left, right, .. } => {
            expr_mentions_var(left, var_name) || expr_mentions_var(right, var_name)
        }
        ExprKind::Call { func, args } => {
            expr_mentions_var(func, var_name) || args.iter().any(|a| expr_mentions_var(a, var_name))
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            expr_mentions_var(receiver, var_name)
                || args.iter().any(|a| expr_mentions_var(a, var_name))
        }
        ExprKind::Field { expr: inner, .. } => expr_mentions_var(inner, var_name),
        ExprKind::Index { expr: inner, index } => {
            expr_mentions_var(inner, var_name) || expr_mentions_var(index, var_name)
        }
        ExprKind::Ref { expr: inner, .. } => expr_mentions_var(inner, var_name),
        ExprKind::Deref(inner) => expr_mentions_var(inner, var_name),
        ExprKind::Block(block) => block.stmts.iter().any(|s| stmt_mentions_var(s, var_name)),
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            expr_mentions_var(condition, var_name)
                || then_branch
                    .stmts
                    .iter()
                    .any(|s| stmt_mentions_var(s, var_name))
                || else_branch
                    .as_ref()
                    .map_or(false, |e| expr_mentions_var(e, var_name))
        }
        ExprKind::Return(Some(inner)) => expr_mentions_var(inner, var_name),
        ExprKind::Assign { target, value, .. } => {
            expr_mentions_var(target, var_name) || expr_mentions_var(value, var_name)
        }
        ExprKind::Tuple(elems) | ExprKind::Array(elems) => {
            elems.iter().any(|e| expr_mentions_var(e, var_name))
        }
        // Macro calls may reference any variable - conservatively assume yes
        ExprKind::Macro { .. } => true,
        _ => false,
    }
}

fn extract_enum_name_from_pattern(pattern: &ast::Pattern) -> Option<String> {
    match &pattern.kind {
        ast::PatternKind::TupleStruct { path, .. }
        | ast::PatternKind::Path(path)
        | ast::PatternKind::Struct { path, .. } => {
            if path.segments.len() >= 2 {
                Some(
                    path.segments[path.segments.len() - 2]
                        .ident
                        .name
                        .to_string(),
                )
            } else {
                None
            }
        }
        ast::PatternKind::Or(patterns) => patterns.iter().find_map(extract_enum_name_from_pattern),
        _ => None,
    }
}

fn extract_covered_variants(pattern: &ast::Pattern) -> Vec<String> {
    match &pattern.kind {
        ast::PatternKind::TupleStruct { path, .. } => {
            if let Some(ident) = path.last_ident() {
                vec![ident.name.to_string()]
            } else {
                vec![]
            }
        }
        ast::PatternKind::Path(path) => {
            if let Some(ident) = path.last_ident() {
                vec![ident.name.to_string()]
            } else {
                vec![]
            }
        }
        ast::PatternKind::Struct { path, .. } => {
            if let Some(ident) = path.last_ident() {
                vec![ident.name.to_string()]
            } else {
                vec![]
            }
        }
        ast::PatternKind::Ident { .. } => {
            // A bare identifier without a subpattern is a catch-all binding.
            vec!["*".to_string()]
        }
        ast::PatternKind::Wildcard => vec!["*".to_string()],
        ast::PatternKind::Or(patterns) => {
            patterns.iter().flat_map(extract_covered_variants).collect()
        }
        _ => vec![],
    }
}

/// A match arm is an unguarded catch-all when it has no guard and its pattern
/// matches every value of the scrutinee type. Only such an arm makes a scalar
/// match exhaustive on its own; a guard can always fail, so a guarded arm never
/// closes the match.
fn arm_is_unguarded_catch_all(arm: &ast::MatchArm) -> bool {
    arm.guard.is_none() && pattern_is_irrefutable(&arm.pattern)
}

/// Whether a pattern matches every value of its type, ignoring any guard. A bare
/// binding (`x`) and `_` are irrefutable; `x @ inner`, parentheses, and `a | b`
/// follow their inner patterns.
fn pattern_is_irrefutable(pat: &ast::Pattern) -> bool {
    match &pat.kind {
        ast::PatternKind::Wildcard => true,
        ast::PatternKind::Ident {
            subpattern: None, ..
        } => true,
        ast::PatternKind::Ident {
            subpattern: Some(inner),
            ..
        }
        | ast::PatternKind::Paren(inner) => pattern_is_irrefutable(inner),
        ast::PatternKind::Or(alts) => alts.iter().any(pattern_is_irrefutable),
        _ => false,
    }
}

/// Whether a pattern uses a range anywhere (`0..=9`, including inside `a | b`,
/// parentheses, or an `x @` binding). Range coverage over an integer or char
/// type is not computed here, so a match that uses any range is accepted rather
/// than risk rejecting a program a range makes exhaustive.
fn pattern_uses_range(pat: &ast::Pattern) -> bool {
    match &pat.kind {
        ast::PatternKind::Range { .. } => true,
        ast::PatternKind::Ident {
            subpattern: Some(inner),
            ..
        }
        | ast::PatternKind::Paren(inner) => pattern_uses_range(inner),
        ast::PatternKind::Or(alts) => alts.iter().any(pattern_uses_range),
        _ => false,
    }
}

/// Record which boolean literals a pattern covers, following `a | b` and
/// parentheses. Used to tell whether the `true` and `false` cases are both
/// present in a `bool` match.
fn collect_bool_literals(pat: &ast::Pattern, covers_true: &mut bool, covers_false: &mut bool) {
    match &pat.kind {
        ast::PatternKind::Literal(ast::Literal::Bool(true)) => *covers_true = true,
        ast::PatternKind::Literal(ast::Literal::Bool(false)) => *covers_false = true,
        ast::PatternKind::Paren(inner) => collect_bool_literals(inner, covers_true, covers_false),
        ast::PatternKind::Or(alts) => {
            for alt in alts {
                collect_bool_literals(alt, covers_true, covers_false);
            }
        }
        _ => {}
    }
}

/// Whether an array element type may participate in elementwise broadcasting
/// (`.+ .- .* ./`). Broadcasting is defined only for numeric elements
/// (integer/float): the C backend lowers each element to a scalar arithmetic op,
/// which is meaningful for numbers only. Non-numeric elements (`str`, `bool`,
/// aggregates, ...) are rejected at the type level so they never reach codegen
/// as a raw C error.
///
/// Still-unresolved element kinds pass through so we do not over-reject during
/// inference: a bare type variable / inference var / generic `Param` may yet
/// resolve to a number, and `Error` passes through to avoid cascading a second
/// diagnostic on top of an already-reported error.
fn is_broadcastable_elem(k: &TyKind) -> bool {
    matches!(
        k,
        TyKind::Int(_)
            | TyKind::Float(_)
            | TyKind::Var(_)
            | TyKind::Infer(_)
            | TyKind::Param(_, _)
            | TyKind::Error
    )
}

/// Function-style diagnostic builtins that take a format string plus ANY number
/// of arguments and return unit (`println("{} {}", a, b)`). They must not be
/// arity-checked, and their shared binding must not be monomorphized by the
/// first call in a scope.
fn is_variadic_print_call(name: &str) -> bool {
    matches!(name, "println" | "print" | "eprintln" | "eprint")
}

impl<'ctx> TypeInfer<'ctx> {
    /// Create a new type inference engine.
    pub fn new(ctx: &'ctx mut TypeContext) -> Self {
        Self {
            ctx,
            unifier: Unifier::new(),
            errors: Vec::new(),
            resume_tails: None,
            return_ty: None,
            trait_env: None,
            builtin_traits: None,
            well_known_types: WellKnownTypes::default(),
            effect_ctx: super::effects::EffectContext::new(),
            current_effects: super::effects::EffectRow::empty(),
            capability_sources: BTreeMap::new(),
            propagated_effect_sources: BTreeMap::new(),
            source_bindings: vec![BTreeMap::new()],
            loop_break_source_frames: Vec::new(),
            loop_break_type_frames: Vec::new(),
            has_return: false,
            unannotated_lets: Vec::new(),
            borrow_state: super::ty::BorrowState::new(),
            source_text: None,
            source_id: None,
            linear_slots: HashMap::new(),
            unsafe_depth: 0,
            borrow_depth: 0,
            negated_literal: false,
            loop_depth: 0,
            linear_loop_markers: Vec::new(),
            linear_shadow_stack: Vec::new(),
            loop_label_stack: Vec::new(),
            macro_sources: HashMap::new(),
        }
    }

    /// Create a new type inference engine with source text for token evidence.
    pub fn with_source_text(
        ctx: &'ctx mut TypeContext,
        source_text: Arc<str>,
        source_id: Option<SourceId>,
    ) -> Self {
        let mut infer = Self::new(ctx);
        infer.source_text = Some(source_text);
        infer.source_id = source_id;
        infer
    }

    /// Create a new type inference engine with trait resolution support.
    pub fn with_traits(
        ctx: &'ctx mut TypeContext,
        trait_env: Arc<TraitEnv>,
        builtin_traits: Arc<BuiltinTraits>,
    ) -> Self {
        Self {
            ctx,
            unifier: Unifier::new(),
            errors: Vec::new(),
            resume_tails: None,
            return_ty: None,
            trait_env: Some(trait_env),
            builtin_traits: Some(builtin_traits),
            well_known_types: WellKnownTypes::default(),
            effect_ctx: super::effects::EffectContext::new(),
            current_effects: super::effects::EffectRow::empty(),
            capability_sources: BTreeMap::new(),
            propagated_effect_sources: BTreeMap::new(),
            source_bindings: vec![BTreeMap::new()],
            loop_break_source_frames: Vec::new(),
            loop_break_type_frames: Vec::new(),
            has_return: false,
            unannotated_lets: Vec::new(),
            borrow_state: super::ty::BorrowState::new(),
            source_text: None,
            source_id: None,
            linear_slots: HashMap::new(),
            unsafe_depth: 0,
            borrow_depth: 0,
            negated_literal: false,
            loop_depth: 0,
            linear_loop_markers: Vec::new(),
            linear_shadow_stack: Vec::new(),
            loop_label_stack: Vec::new(),
            macro_sources: HashMap::new(),
        }
    }

    /// Get the current accumulated effect row.
    pub fn current_effect_row(&self) -> &super::effects::EffectRow {
        &self.current_effects
    }

    /// Get the ambient capability calls that contributed to the effect row.
    pub fn capability_sources(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.capability_sources
    }

    /// Get effectful callees that contributed capability effects to the row.
    pub fn propagated_effect_sources(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.propagated_effect_sources
    }

    fn record_capability_source(&mut self, effect_name: &str, source_name: &str) {
        self.capability_sources
            .entry(effect_name.to_string())
            .or_default()
            .insert(source_name.to_string());
    }

    fn record_propagated_effect_source(&mut self, effect_name: &str, callee_name: &str) {
        self.propagated_effect_sources
            .entry(effect_name.to_string())
            .or_default()
            .insert(callee_name.to_string());
    }

    fn record_effectful_argument_sources(
        &mut self,
        param: &Ty,
        arg_sources: &[String],
        callee_effects: &super::effects::EffectRow,
    ) {
        if arg_sources.is_empty() {
            return;
        }

        let param_ty = self.apply(param);
        if let TyKind::Fn(param_fn) = &param_ty.kind {
            for effect in &param_fn.effects.effects {
                if callee_effects.contains(effect)
                    && super::capabilities::is_capability_effect(effect.name.as_ref())
                {
                    for source in arg_sources {
                        self.record_propagated_effect_source(effect.name.as_ref(), source);
                    }
                }
            }
        }
    }

    fn record_macro_capability(&mut self, macro_name: &str) {
        if let Some(effect_name) = super::capabilities::capability_effect_for_macro(macro_name) {
            self.current_effects
                .add(super::effects::Effect::new(effect_name));
            self.record_capability_source(effect_name, &format!("{}!", macro_name));
        }
    }

    fn record_call_capability(&mut self, call_source: &str) {
        let lookup_name = call_source.rsplit("::").next().unwrap_or(call_source);
        if self.ctx.is_foreign_function(lookup_name) {
            if let Some(effect_name) = super::capabilities::capability_effect_for_call(lookup_name)
            {
                self.current_effects
                    .add(super::effects::Effect::new(effect_name));
                self.record_capability_source(effect_name, call_source);
            } else {
                self.current_effects
                    .add(super::effects::Effect::new(super::capabilities::FOREIGN));
                self.record_capability_source(super::capabilities::FOREIGN, call_source);
            }
            return;
        }
        // A user-defined (non-foreign) function shadows an ambient builtin
        // name (e.g. `fn exit(x: i32) -> i32`); its own effects, if any, are
        // checked via the binding's function type. Pre-registered builtin
        // placeholders like `println` use `TyKind::Var`, not `TyKind::Fn`.
        if let Some(binding_ty) = self.ctx.lookup_var(lookup_name) {
            if matches!(self.apply(&binding_ty).kind, TyKind::Fn { .. }) {
                return;
            }
        }
        if let Some(effect_name) = super::capabilities::capability_effect_for_call(lookup_name) {
            self.current_effects
                .add(super::effects::Effect::new(effect_name));
            self.record_capability_source(effect_name, call_source);
        }
    }

    fn record_path_capability(&mut self, path_source: &str) {
        let lookup_name = path_source.rsplit("::").next().unwrap_or(path_source);
        if self.ctx.is_foreign_static(lookup_name) {
            self.current_effects
                .add(super::effects::Effect::new(super::capabilities::FOREIGN));
            self.record_capability_source(super::capabilities::FOREIGN, path_source);
        }
    }

    /// Type-check the argument expressions of a macro call. Format arguments
    /// are borrowed by the macro, so a linear value is read, not consumed.
    fn check_macro_args(&mut self, macro_name: &str, tokens: &[ast::TokenTree]) {
        let Some(skip_first) = super::macro_args::macro_arg_policy(macro_name) else {
            return;
        };
        let Some(source_id) = first_token_source(tokens) else {
            return;
        };
        let file = match self.macro_sources.get(&source_id) {
            Some(file) => file.clone(),
            None => {
                let Some(text) = crate::lexer::source_text_for_id(source_id) else {
                    return;
                };
                let file = Arc::new(SourceFile::with_registered_id(source_id, text));
                self.macro_sources.insert(source_id, file.clone());
                file
            }
        };
        let args = super::macro_args::macro_arg_exprs(tokens, skip_first, &file);
        self.borrow_depth += 1;
        for arg in &args {
            let _ = self.infer_expr(arg);
        }
        self.borrow_depth = self.borrow_depth.saturating_sub(1);
    }

    /// Reject a formatting macro whose first argument is not a string literal.
    ///
    /// The lowering (`prepare_format_call`) takes the format string from the
    /// first string literal anywhere in the token tree and skips every token
    /// before it. For `println!(read_file("ops.toml"))` that literal is the
    /// path argument, so the program printed `ops.toml` and never read the
    /// file. A raw string (`r#"..."#`) is not recognised as a format string
    /// at all, so it printed an empty line. Failing closed here turns both
    /// silent miscompiles into a source-located error with a fix suggestion.
    fn check_format_macro_first_arg(
        &mut self,
        macro_name: &str,
        tokens: &[ast::TokenTree],
        span: Span,
    ) {
        use crate::lexer::LiteralKind;

        if !matches!(
            macro_name,
            "println" | "print" | "eprintln" | "eprint" | "format"
        ) {
            return;
        }
        // The parser may hand over the arguments either bare or wrapped in
        // the macro's own delimiter group.
        let inner: &[ast::TokenTree] = match tokens {
            [ast::TokenTree::Delimited { tokens: inner, .. }] => inner,
            other => other,
        };
        let Some(first) = inner.first() else {
            // `println!()` prints a bare newline; nothing to check.
            return;
        };
        let found = match first {
            ast::TokenTree::Token(Token {
                kind: TokenKind::Literal { kind, .. },
                ..
            }) => match kind {
                LiteralKind::Str { .. } | LiteralKind::RawStr { .. } => return,
                _ => "a non-string literal",
            },
            _ => "an expression",
        };
        let error = TypeError::FormatArgNotStringLiteral {
            macro_name: macro_name.to_string(),
            found: found.to_string(),
        };
        let mut with_span = TypeErrorWithSpan::new(error.clone(), span);
        if let Some(help) = error.suggestion() {
            with_span = with_span.with_help(help);
        }
        if found != "a raw string literal" {
            if let Some(fix) = format_arg_fix(macro_name, first, inner) {
                with_span = with_span.with_fix(fix);
            }
        }
        self.errors.push(with_span);
    }

    fn record_macro_token_capabilities(&mut self, tokens: &[ast::TokenTree]) {
        let flat_tokens = tokens
            .iter()
            .filter_map(|tree| match tree {
                ast::TokenTree::Token(token) => Some(token),
                ast::TokenTree::Delimited { .. } => None,
            })
            .collect::<Vec<_>>();
        self.record_flat_macro_token_capabilities(&flat_tokens);

        for tree in tokens {
            if let ast::TokenTree::Delimited { tokens: inner, .. } = tree {
                self.record_macro_token_capabilities(inner);
            }
        }
    }

    fn record_flat_macro_token_capabilities(&mut self, tokens: &[&Token]) {
        let mut index = 0usize;
        while index < tokens.len() {
            let Some((source, next_index)) = self.macro_token_path_at(tokens, index) else {
                index += 1;
                continue;
            };

            if matches!(
                tokens.get(next_index).map(|token| &token.kind),
                Some(TokenKind::Not)
            ) {
                let macro_name = source.rsplit("::").next().unwrap_or(source.as_str());
                self.record_macro_capability(macro_name);
                index = next_index + 1;
            } else if matches!(
                tokens.get(next_index).map(|token| &token.kind),
                Some(TokenKind::OpenDelim(Delimiter::Paren))
            ) {
                self.record_call_capability(&source);
                index = next_index;
            } else {
                self.record_path_capability(&source);
                index = next_index;
            }
        }
    }

    fn macro_token_path_at(&self, tokens: &[&Token], start: usize) -> Option<(String, usize)> {
        let mut segments = Vec::new();
        let mut index = start;

        loop {
            let token = tokens.get(index)?;
            if !matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent) {
                return None;
            }
            segments.push(self.macro_token_ident_text(token)?);
            index += 1;

            if !matches!(
                tokens.get(index).map(|token| &token.kind),
                Some(TokenKind::ColonColon)
            ) {
                break;
            }
            index += 1;
        }

        Some((segments.join("::"), index))
    }

    fn macro_token_ident_text(&self, token: &Token) -> Option<String> {
        let range = token.span.to_range();
        if let Some(source) = source_text_for_id(token.span.source_id) {
            return source.get(range).map(str::to_string);
        }

        if let Some(source_id) = self.source_id {
            if token.span.source_id != source_id {
                return None;
            }
        }
        let source = self.source_text.as_ref()?;
        source.get(range).map(str::to_string)
    }

    fn record_effectful_callee_sources(
        &mut self,
        call_sources: &[String],
        effects: &super::effects::EffectRow,
    ) {
        if effects.is_empty() {
            return;
        }

        self.current_effects = self.current_effects.merge(effects);
        for source in call_sources {
            let lookup_name = source.rsplit("::").next().unwrap_or(source);
            let direct_ambient_effect =
                super::capabilities::capability_effect_for_call(lookup_name);
            let is_direct_foreign_call = self.ctx.is_foreign_function(lookup_name);
            for effect in &effects.effects {
                if super::capabilities::is_capability_effect(effect.name.as_ref()) {
                    if direct_ambient_effect == Some(effect.name.as_ref()) {
                        self.record_capability_source(effect.name.as_ref(), source);
                    } else if is_direct_foreign_call
                        && effect.name.as_ref() == super::capabilities::FOREIGN
                    {
                        self.record_capability_source(effect.name.as_ref(), source);
                    } else {
                        self.record_propagated_effect_source(effect.name.as_ref(), source);
                    }
                }
            }
        }
    }

    fn push_scope(&mut self, kind: ScopeKind) {
        self.ctx.push_scope(kind);
        self.source_bindings.push(BTreeMap::new());
        let is_loop = matches!(kind, ScopeKind::Loop);
        self.linear_loop_markers.push(is_loop);
        if is_loop {
            self.loop_depth += 1;
        }
        self.linear_shadow_stack.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.ctx.pop_scope();
        if self.source_bindings.len() > 1 {
            self.source_bindings.pop();
        }
        if let Some(true) = self.linear_loop_markers.pop() {
            self.loop_depth = self.loop_depth.saturating_sub(1);
        }
        // Restore linear slots shadowed by bindings in the scope being popped,
        // so an inner shadow cannot revive/alter an outer binding's state.
        if let Some(frame) = self.linear_shadow_stack.pop() {
            for (name, prev) in frame {
                match prev {
                    Some(slot) => {
                        self.linear_slots.insert(name, slot);
                    }
                    None => {
                        self.linear_slots.remove(&name);
                    }
                }
            }
        }
    }

    // =========================================================================
    // LINEAR RESOURCE TRACKING (no-cloning / no-double-spend)
    //
    // A binding whose nominal type is marked `#[linear]` may be moved/consumed
    // at most once. Borrows (`&x`) do not consume. Ordinary (non-linear) types
    // are untracked and keep copy-like reuse. The analysis is intentionally
    // conservative: it favors soundness (never let a linear value be used
    // twice) over completeness (it may reject some safe programs, e.g. a
    // by-value field read of a linear local, or a consume inside a loop).
    // =========================================================================

    /// If `ty` resolves to a `#[linear]` nominal type, return its `DefId`.
    fn linear_def_of(&self, ty: &Ty) -> Option<DefId> {
        match self.apply(ty).kind {
            TyKind::Adt(def_id, _) if self.ctx.is_linear_def(def_id) => Some(def_id),
            _ => None,
        }
    }

    /// Register a function parameter (bound into the context by the checker,
    /// not via this inferer's `bind_pattern`) for linear resource tracking.
    /// Without this, a function consuming its own linear parameter twice would
    /// escape no-cloning enforcement.
    pub fn register_linear_param(&mut self, name: &str, ty: &Ty) {
        self.register_linear_local(name, ty);
    }

    /// Register a freshly-bound local/param. If its type is linear it becomes a
    /// tracked, live linear slot; otherwise any prior tracking for that name is
    /// cleared (a non-linear shadow is not resource-tracked).
    fn register_linear_local(&mut self, name: &str, ty: &Ty) {
        // Record what this name's slot was BEFORE this (re)binding, so the
        // enclosing scope can restore it on exit (shadowing must not leak out).
        let prev = self.linear_slots.get(name).cloned();
        if let Some(frame) = self.linear_shadow_stack.last_mut() {
            frame.entry(name.to_string()).or_insert(prev);
        }
        if self.linear_def_of(ty).is_some() {
            self.linear_slots.insert(
                name.to_string(),
                LinearSlot {
                    status: LinearStatus::Live,
                    decl_loop_depth: self.loop_depth,
                },
            );
        } else {
            self.linear_slots.remove(name);
        }
    }

    /// Record a by-value use (move) of `name`. Errors if the value was already
    /// consumed, or if it is consumed inside a loop deeper than its declaration
    /// (the loop body may run more than once -> potential double-use).
    fn consume_linear(&mut self, name: &str, span: Span) {
        let Some(slot) = self.linear_slots.get(name).cloned() else {
            return;
        };
        match slot.status {
            LinearStatus::Consumed => {
                self.error(
                    TypeError::LinearUseAfterMove {
                        name: name.to_string(),
                    },
                    span,
                );
            }
            LinearStatus::Live => {
                if self.loop_depth > slot.decl_loop_depth {
                    self.error(
                        TypeError::LinearUseAfterMove {
                            name: name.to_string(),
                        },
                        span,
                    );
                }
                if let Some(s) = self.linear_slots.get_mut(name) {
                    s.status = LinearStatus::Consumed;
                }
            }
        }
    }

    /// Reject a linear-typed value appearing in a position the move-analysis
    /// cannot follow (a tuple/array element, a generic argument, a closure
    /// capture, a value moved out of a reference, ...), where it could be
    /// silently duplicated. Conservative: favors soundness over completeness.
    /// Returns true if it rejected.
    fn reject_linear_escape(&mut self, ty: &Ty, span: Span, context: &str) -> bool {
        if self.linear_def_of(ty).is_some() {
            self.error(
                TypeError::LinearInUnsupportedPosition {
                    context: context.to_string(),
                },
                span,
            );
            true
        } else {
            false
        }
    }

    /// Merge linear slot snapshots from mutually-exclusive control-flow paths.
    /// A binding is Consumed after the join if it was consumed on ANY path
    /// (conservative: a later use must then be rejected).
    fn merge_linear_snapshots(
        snaps: &[HashMap<String, LinearSlot>],
    ) -> HashMap<String, LinearSlot> {
        let mut out: HashMap<String, LinearSlot> = HashMap::new();
        for snap in snaps {
            for (name, slot) in snap {
                let entry = out.entry(name.clone()).or_insert_with(|| slot.clone());
                if slot.status == LinearStatus::Consumed {
                    entry.status = LinearStatus::Consumed;
                }
            }
        }
        out
    }

    fn bind_call_sources(&mut self, name: &str, sources: Vec<String>) {
        let scope_index = self.current_source_binding_scope_index();
        self.bind_call_sources_in_scope(scope_index, name, sources);
    }

    fn bind_call_sources_in_scope(&mut self, scope_index: usize, name: &str, sources: Vec<String>) {
        let sources = Self::dedupe_call_sources(
            sources
                .into_iter()
                .filter(|source| source != name)
                .filter(|source| source != "<closure>")
                .filter(|source| source != "<async>")
                .filter(|source| {
                    let lookup_name = source.rsplit("::").next().unwrap_or(source);
                    super::capabilities::capability_effect_for_call(lookup_name).is_none()
                })
                .collect(),
        );

        if let Some(scope) = self.source_bindings.get_mut(scope_index) {
            scope.remove(name);
            if !sources.is_empty() {
                scope.insert(name.to_string(), sources);
            }
        }
    }

    fn merge_call_sources(&mut self, name: &str, sources: Vec<String>) {
        let mut merged = self
            .lookup_call_source_binding(name)
            .cloned()
            .unwrap_or_default();
        merged.extend(sources);
        self.bind_call_sources(name, merged);
    }

    fn merge_call_sources_in_scope(
        &mut self,
        scope_index: usize,
        name: &str,
        sources: Vec<String>,
    ) {
        let mut merged = self
            .source_bindings
            .get(scope_index)
            .and_then(|scope| scope.get(name))
            .cloned()
            .unwrap_or_default();
        merged.extend(sources);
        self.bind_call_sources_in_scope(scope_index, name, merged);
    }

    fn clear_call_source_tree(&mut self, name: &str) {
        let scope_index = self.current_source_binding_scope_index();
        self.clear_call_source_tree_in_scope(scope_index, name);
    }

    fn clear_call_source_tree_in_scope(&mut self, scope_index: usize, name: &str) {
        let dot_prefix = format!("{name}.");
        let bracket_prefix = format!("{name}[");
        if let Some(scope) = self.source_bindings.get_mut(scope_index) {
            scope.retain(|source, _| {
                source != name
                    && !source.starts_with(&dot_prefix)
                    && !source.starts_with(&bracket_prefix)
            });
        }
    }

    fn current_source_binding_scope_index(&self) -> usize {
        self.source_bindings.len().saturating_sub(1)
    }

    fn source_binding_scope_index_for_mutation(&self, access_source: &str) -> usize {
        let dot_prefix = format!("{access_source}.");
        let bracket_prefix = format!("{access_source}[");
        let root = Self::call_source_root(access_source);

        for (scope_index, scope) in self.source_bindings.iter().enumerate().rev() {
            if scope.contains_key(access_source)
                || scope.keys().any(|source| {
                    source.starts_with(&dot_prefix) || source.starts_with(&bracket_prefix)
                })
                || (root != access_source && scope.contains_key(root))
            {
                return scope_index;
            }
        }

        self.current_source_binding_scope_index()
    }

    fn merge_source_binding_snapshots(
        snapshots: &[Vec<BTreeMap<String, Vec<String>>>],
    ) -> Vec<BTreeMap<String, Vec<String>>> {
        let max_scope_count = snapshots
            .iter()
            .map(std::vec::Vec::len)
            .max()
            .unwrap_or_default();
        let mut merged = vec![BTreeMap::new(); max_scope_count];

        for scope_index in 0..max_scope_count {
            let mut keys = BTreeSet::new();
            for snapshot in snapshots {
                if let Some(scope) = snapshot.get(scope_index) {
                    keys.extend(scope.keys().cloned());
                }
            }

            for key in keys {
                let mut sources = Vec::new();
                for snapshot in snapshots {
                    if let Some(bound_sources) =
                        snapshot.get(scope_index).and_then(|scope| scope.get(&key))
                    {
                        sources.extend(bound_sources.iter().cloned());
                    }
                }

                let sources = Self::dedupe_call_sources(sources);
                if !sources.is_empty() {
                    merged[scope_index].insert(key, sources);
                }
            }
        }

        merged
    }

    fn record_loop_break_source_snapshot(&mut self) {
        let Some(visible_scope_count) = self
            .loop_break_source_frames
            .last()
            .map(|frame| frame.visible_scope_count)
        else {
            return;
        };

        let mut snapshot = self.source_bindings.clone();
        snapshot.truncate(visible_scope_count);
        if let Some(frame) = self.loop_break_source_frames.last_mut() {
            frame.snapshots.push(snapshot);
        }
    }

    fn call_sources_for_name(&self, name: &str) -> Vec<String> {
        let mut sources = vec![name.to_string()];
        if let Some(bound_sources) = self.lookup_call_source_binding(name) {
            sources.extend(bound_sources.iter().cloned());
        }
        Self::dedupe_call_sources(sources)
    }

    fn expand_call_sources_with_bindings(&self, access_sources: Vec<String>) -> Vec<String> {
        let mut sources = access_sources.clone();
        for source in access_sources {
            sources.extend(self.bound_call_sources_for_access(&source));
        }
        Self::dedupe_call_sources(sources)
    }

    fn bound_call_sources_for_access(&self, access_source: &str) -> Vec<String> {
        let root = Self::call_source_root(access_source);
        let wildcard_source = Self::wildcard_index_access_source(access_source);

        for scope in self.source_bindings.iter().rev() {
            if let Some(bound_sources) = scope.get(access_source) {
                return bound_sources.clone();
            }

            if let Some(wildcard_source) = wildcard_source.as_deref() {
                if let Some(bound_sources) = scope.get(wildcard_source) {
                    return bound_sources.clone();
                }
            }

            if root != access_source && scope.contains_key(root) {
                return Vec::new();
            }
        }

        Vec::new()
    }

    fn bound_call_source_tree_for_access(
        &self,
        source_prefix: &str,
        target_prefix: &str,
    ) -> BTreeMap<String, Vec<String>> {
        let dot_prefix = format!("{source_prefix}.");
        let bracket_prefix = format!("{source_prefix}[");
        let mut copied = BTreeMap::new();
        let root = Self::call_source_root(source_prefix);

        for scope in self.source_bindings.iter().rev() {
            for (source, sources) in scope {
                if source == source_prefix
                    || source.starts_with(&dot_prefix)
                    || source.starts_with(&bracket_prefix)
                {
                    let suffix = &source[source_prefix.len()..];
                    copied
                        .entry(format!("{target_prefix}{suffix}"))
                        .or_insert_with(|| sources.clone());
                }
            }

            if scope.contains_key(source_prefix)
                || (root != source_prefix && scope.contains_key(root))
            {
                break;
            }
        }

        copied
    }

    fn has_bound_call_source_descendants(&self, source_prefix: &str) -> bool {
        let dot_prefix = format!("{source_prefix}.");
        let bracket_prefix = format!("{source_prefix}[");
        let root = Self::call_source_root(source_prefix);
        for scope in self.source_bindings.iter().rev() {
            if scope.keys().any(|source| {
                source.starts_with(&dot_prefix) || source.starts_with(&bracket_prefix)
            }) {
                return true;
            }

            if scope.contains_key(source_prefix)
                || (root != source_prefix && scope.contains_key(root))
            {
                return false;
            }
        }

        false
    }

    fn expr_has_bound_call_source_descendants(&self, expr: &ast::Expr) -> bool {
        self.call_sources(expr)
            .iter()
            .any(|source| self.has_bound_call_source_descendants(source))
    }

    fn bind_bound_call_source_tree(
        &mut self,
        source_prefix: &str,
        target_prefix: &str,
        merge: bool,
    ) -> bool {
        let scope_index = self.current_source_binding_scope_index();
        self.bind_bound_call_source_tree_in_scope(scope_index, source_prefix, target_prefix, merge)
    }

    fn bind_bound_call_source_tree_in_scope(
        &mut self,
        scope_index: usize,
        source_prefix: &str,
        target_prefix: &str,
        merge: bool,
    ) -> bool {
        let copied = self.bound_call_source_tree_for_access(source_prefix, target_prefix);
        let has_copied_sources = !copied.is_empty();
        for (target, sources) in copied {
            self.bind_member_call_sources_in_scope(scope_index, &target, sources, merge);
        }
        has_copied_sources
    }

    fn wildcard_index_access_source(access_source: &str) -> Option<String> {
        let mut wildcard = String::with_capacity(access_source.len());
        let mut chars = access_source.chars();
        let mut changed = false;

        while let Some(ch) = chars.next() {
            if ch == '[' {
                wildcard.push('[');
                for inner in chars.by_ref() {
                    if inner == ']' {
                        wildcard.push(']');
                        changed = true;
                        break;
                    }
                }
            } else {
                wildcard.push(ch);
            }
        }

        changed.then_some(wildcard)
    }

    fn call_source_root(source: &str) -> &str {
        let dot_index = source.find('.');
        let bracket_index = source.find('[');
        let split_index = match (dot_index, bracket_index) {
            (Some(dot), Some(bracket)) => dot.min(bracket),
            (Some(dot), None) => dot,
            (None, Some(bracket)) => bracket,
            (None, None) => return source,
        };
        &source[..split_index]
    }

    fn bound_call_sources_for_member(&self, expr: &ast::Expr, member: &str) -> Vec<String> {
        let mut sources = Vec::new();
        for base in self.call_sources(expr) {
            let access_source = format!("{}.{}", base, member);
            sources.extend(self.bound_call_sources_for_access(&access_source));
        }
        Self::dedupe_call_sources(sources)
    }

    fn bound_call_sources_for_index(&self, expr: &ast::Expr, index: usize) -> Vec<String> {
        let mut sources = Vec::new();
        for base in self.call_sources(expr) {
            let access_source = format!("{}[{}]", base, index);
            sources.extend(self.bound_call_sources_for_access(&access_source));
        }
        Self::dedupe_call_sources(sources)
    }

    fn tuple_struct_constructor_field_count(&self, func: &ast::Expr) -> Option<usize> {
        let name = match &func.kind {
            ExprKind::Ident(ident) => ident.name.as_ref(),
            ExprKind::Path(path) => path.last_ident()?.name.as_ref(),
            ExprKind::Paren(inner) => return self.tuple_struct_constructor_field_count(inner),
            _ => return None,
        };

        let type_def = if name == "Self" {
            match self.ctx.get_self_ty().map(|t| &t.kind) {
                Some(TyKind::Adt(def_id, _)) => self.ctx.lookup_type(*def_id)?,
                _ => return None,
            }
        } else {
            self.ctx.lookup_type_by_name(name)?
        };
        if let TypeDefKind::Struct(struct_def) = &type_def.kind {
            if struct_def.is_tuple {
                return Some(struct_def.fields.len());
            }
        }
        None
    }

    fn is_tuple_struct_constructor_call(&self, func: &ast::Expr, arg_count: usize) -> bool {
        self.tuple_struct_constructor_field_count(func)
            .is_some_and(|field_count| field_count == arg_count)
    }

    fn enum_variant_constructor_field_count(&self, func: &ast::Expr) -> Option<usize> {
        let path = match &func.kind {
            ExprKind::Path(path) => path,
            ExprKind::Paren(inner) => return self.enum_variant_constructor_field_count(inner),
            _ => return None,
        };

        if path.segments.len() < 2 {
            return None;
        }

        let enum_name = path.segments[path.segments.len() - 2].ident.name.as_ref();
        let variant_name = path.last_ident()?.name.as_ref();
        let type_def = self.ctx.lookup_type_by_name(enum_name)?;
        if let TypeDefKind::Enum(enum_def) = &type_def.kind {
            return enum_def
                .variants
                .iter()
                .find(|variant| variant.name.as_ref() == variant_name)
                .map(|variant| variant.fields.len());
        }
        None
    }

    fn enum_variant_constructor_type(&self, path: &ast::Path) -> Option<Ty> {
        if path.segments.len() < 2 {
            return None;
        }

        let enum_name = path.segments[path.segments.len() - 2].ident.name.as_ref();
        let variant_name = path.last_ident()?.name.as_ref();
        let type_def = self.ctx.lookup_type_by_name(enum_name)?;
        let TypeDefKind::Enum(enum_def) = &type_def.kind else {
            return None;
        };
        let variant = enum_def
            .variants
            .iter()
            .find(|variant| variant.name.as_ref() == variant_name)?;
        let substs: Vec<Ty> = type_def.generics.iter().map(|_| Ty::fresh_var()).collect();
        let ret = Ty::adt(type_def.def_id, substs.clone());
        if variant.fields.is_empty() {
            return Some(ret);
        }

        let params = variant
            .fields
            .iter()
            .map(|(_, ty)| ty.substitute_params(&substs))
            .collect();
        Some(Ty::function(params, ret))
    }

    fn enum_variant_named_field_types(
        &self,
        path: &ast::Path,
        substs: &[Ty],
    ) -> Option<Vec<(Arc<str>, Ty)>> {
        if path.segments.len() < 2 {
            return None;
        }

        let enum_name = path.segments[path.segments.len() - 2].ident.name.as_ref();
        let variant_name = path.last_ident()?.name.as_ref();
        let type_def = self.ctx.lookup_type_by_name(enum_name)?;
        let TypeDefKind::Enum(enum_def) = &type_def.kind else {
            return None;
        };
        let variant = enum_def
            .variants
            .iter()
            .find(|variant| variant.name.as_ref() == variant_name)?;
        variant
            .fields
            .iter()
            .map(|(name, ty)| {
                name.as_ref()
                    .map(|name| (name.clone(), ty.substitute_params(substs)))
            })
            .collect()
    }

    fn enum_variant_named_constructor_info(
        &self,
        path: &ast::Path,
    ) -> Option<(DefId, Vec<Ty>, Vec<(Arc<str>, Ty)>)> {
        if path.segments.len() < 2 {
            return None;
        }

        let enum_name = path.segments[path.segments.len() - 2].ident.name.as_ref();
        let type_def = self.ctx.lookup_type_by_name(enum_name)?;
        let substs: Vec<Ty> = type_def.generics.iter().map(|_| Ty::fresh_var()).collect();
        let field_types = self.enum_variant_named_field_types(path, &substs)?;
        Some((type_def.def_id, substs, field_types))
    }

    fn is_positional_constructor_call(&self, func: &ast::Expr, arg_count: usize) -> bool {
        self.is_tuple_struct_constructor_call(func, arg_count)
            || self
                .enum_variant_constructor_field_count(func)
                .is_some_and(|field_count| field_count == arg_count)
    }

    fn named_aggregate_field_names(&self, path: &ast::Path) -> Vec<String> {
        if let Some(name) = path.last_ident().map(|ident| ident.name.as_ref()) {
            if let Some(type_def) = self.ctx.lookup_type_by_name(name) {
                if let TypeDefKind::Struct(struct_def) = &type_def.kind {
                    if !struct_def.is_tuple {
                        return struct_def
                            .fields
                            .iter()
                            .map(|(field, _)| field.to_string())
                            .collect();
                    }
                }
            }
        }

        if path.segments.len() < 2 {
            return Vec::new();
        }

        let enum_name = path.segments[path.segments.len() - 2].ident.name.as_ref();
        let variant_name = path
            .last_ident()
            .map(|ident| ident.name.as_ref())
            .unwrap_or("");
        let Some(type_def) = self.ctx.lookup_type_by_name(enum_name) else {
            return Vec::new();
        };
        let TypeDefKind::Enum(enum_def) = &type_def.kind else {
            return Vec::new();
        };

        enum_def
            .variants
            .iter()
            .find(|variant| variant.name.as_ref() == variant_name)
            .map(|variant| {
                variant
                    .fields
                    .iter()
                    .filter_map(|(field, _)| field.as_ref().map(|field| field.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn call_access_sources(&self, expr: &ast::Expr) -> Vec<String> {
        match &expr.kind {
            ExprKind::Ident(ident) => vec![ident.name.to_string()],
            ExprKind::Path(path) => vec![path
                .segments
                .iter()
                .map(|segment| segment.ident.name.as_ref())
                .collect::<Vec<_>>()
                .join("::")],
            ExprKind::Field { expr, field } => self
                .call_access_sources(expr)
                .into_iter()
                .map(|base| format!("{}.{}", base, field.name))
                .collect(),
            ExprKind::TupleField { expr, index, .. } => self
                .call_access_sources(expr)
                .into_iter()
                .map(|base| format!("{}.{}", base, index))
                .collect(),
            ExprKind::Index { expr, index } => self
                .call_access_sources(expr)
                .into_iter()
                .map(|base| {
                    if let Some(index_source) = self.index_source(index) {
                        format!("{}[{}]", base, index_source)
                    } else {
                        format!("{}[]", base)
                    }
                })
                .collect(),
            ExprKind::Paren(inner) => self.call_access_sources(inner),
            _ => Vec::new(),
        }
    }

    fn bind_assigned_call_sources(
        &mut self,
        target: &ast::Expr,
        value: &ast::Expr,
        value_sources: Vec<String>,
        target_ty: &Ty,
    ) {
        for target_source in self.call_access_sources(target) {
            let scope_index = self.source_binding_scope_index_for_mutation(&target_source);
            self.clear_call_source_tree_in_scope(scope_index, &target_source);
            let copied_members = self.bind_assigned_aggregate_member_sources(
                scope_index,
                &target_source,
                value,
                target_ty,
            );
            self.bind_aggregate_call_sources_in_scope(scope_index, &target_source, value);
            if !copied_members && !self.expr_binds_aggregate_members(value) {
                self.bind_call_sources_in_scope(scope_index, &target_source, value_sources.clone());
            }
        }
    }

    fn bind_assigned_aggregate_member_sources(
        &mut self,
        scope_index: usize,
        target_name: &str,
        value: &ast::Expr,
        target_ty: &Ty,
    ) -> bool {
        let mut copied = false;
        for member in self.aggregate_member_accesses(target_ty) {
            let target_member = format!("{target_name}{member}");
            let inherited_sources = self.inherited_member_sources(value, &member);
            if !inherited_sources.is_empty() {
                copied = true;
            }
            self.bind_member_call_sources_in_scope(
                scope_index,
                &target_member,
                inherited_sources,
                false,
            );
            for source in self.call_sources(value) {
                let source_member = format!("{source}{member}");
                if self.bind_bound_call_source_tree_in_scope(
                    scope_index,
                    &source_member,
                    &target_member,
                    false,
                ) {
                    copied = true;
                }
            }
        }
        copied
    }

    fn aggregate_member_accesses(&self, target_ty: &Ty) -> Vec<String> {
        let resolved = self.apply(target_ty);
        match &resolved.kind {
            TyKind::Tuple(elems) => (0..elems.len()).map(|index| format!(".{index}")).collect(),
            TyKind::Array(_, _) | TyKind::Slice(_) => vec!["[]".to_string()],
            TyKind::Adt(def_id, _) => self
                .ctx
                .lookup_type(*def_id)
                .and_then(|type_def| match &type_def.kind {
                    TypeDefKind::Struct(struct_def) if struct_def.is_tuple => Some(
                        (0..struct_def.fields.len())
                            .map(|index| format!(".{index}"))
                            .collect(),
                    ),
                    TypeDefKind::Struct(struct_def) => Some(
                        struct_def
                            .fields
                            .iter()
                            .map(|(field, _)| format!(".{field}"))
                            .collect(),
                    ),
                    TypeDefKind::Enum(_) => None,
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn inherited_member_sources(&self, value: &ast::Expr, member_access: &str) -> Vec<String> {
        Self::dedupe_call_sources(
            self.call_sources(value)
                .into_iter()
                .flat_map(|source| {
                    let access_source = format!("{source}{member_access}");
                    self.bound_call_sources_for_access(&access_source)
                })
                .collect(),
        )
    }

    fn expr_binds_aggregate_members(&self, expr: &ast::Expr) -> bool {
        match &expr.kind {
            ExprKind::Tuple(_)
            | ExprKind::Array(_)
            | ExprKind::ArrayRepeat { .. }
            | ExprKind::Struct { .. } => true,
            ExprKind::Call { func, args } => self.is_positional_constructor_call(func, args.len()),
            ExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                then_branch
                    .tail_expr()
                    .is_some_and(|expr| self.expr_binds_aggregate_members(expr))
                    || else_branch
                        .as_deref()
                        .is_some_and(|expr| self.expr_binds_aggregate_members(expr))
            }
            ExprKind::Match { arms, .. } => arms
                .iter()
                .any(|arm| self.expr_binds_aggregate_members(&arm.body)),
            ExprKind::Block(block) | ExprKind::Unsafe(block) => block
                .tail_expr()
                .is_some_and(|expr| self.expr_binds_aggregate_members(expr)),
            ExprKind::Paren(inner)
            | ExprKind::Deref(inner)
            | ExprKind::Cast { expr: inner, .. }
            | ExprKind::Ref { expr: inner, .. } => self.expr_binds_aggregate_members(inner),
            _ => false,
        }
    }

    fn bind_pattern_to_call_sources(&mut self, pattern: &ast::Pattern, sources: Vec<String>) {
        match &pattern.kind {
            ast::PatternKind::Ident {
                name, subpattern, ..
            } => {
                self.clear_call_source_tree(name.name.as_ref());
                self.bind_call_sources(name.name.as_ref(), sources.clone());
                if let Some(subpattern) = subpattern {
                    self.bind_pattern_to_call_sources(subpattern, sources);
                }
            }
            ast::PatternKind::Paren(inner)
            | ast::PatternKind::Ref { pattern: inner, .. }
            | ast::PatternKind::Box(inner) => {
                self.bind_pattern_to_call_sources(inner, sources);
            }
            ast::PatternKind::Or(patterns) => {
                for pattern in patterns {
                    self.bind_pattern_to_call_sources(pattern, sources.clone());
                }
            }
            _ => {}
        }
    }

    fn bind_pattern_to_call_source_tree(&mut self, pattern: &ast::Pattern, source_prefix: &str) {
        self.bind_pattern_to_call_source_tree_inner(pattern, source_prefix, false);
    }

    fn bind_pattern_to_call_source_tree_inner(
        &mut self,
        pattern: &ast::Pattern,
        source_prefix: &str,
        merge: bool,
    ) {
        match &pattern.kind {
            ast::PatternKind::Ident {
                name, subpattern, ..
            } => {
                self.bind_bound_call_source_tree(source_prefix, name.name.as_ref(), merge);
                if let Some(subpattern) = subpattern {
                    self.bind_pattern_to_call_source_tree_inner(subpattern, source_prefix, merge);
                }
            }
            ast::PatternKind::Tuple(patterns) | ast::PatternKind::TupleStruct { patterns, .. } => {
                for (index, pattern) in patterns.iter().enumerate() {
                    let member_source = format!("{source_prefix}.{index}");
                    self.bind_pattern_to_call_source_tree_inner(pattern, &member_source, merge);
                }
            }
            ast::PatternKind::Slice(patterns) => {
                for (index, pattern) in patterns.iter().enumerate() {
                    let member_source = format!("{source_prefix}[{index}]");
                    self.bind_pattern_to_call_source_tree_inner(pattern, &member_source, merge);
                }
            }
            ast::PatternKind::Struct { fields, .. } => {
                for field in fields {
                    let member_source = format!("{}.{}", source_prefix, field.name.name);
                    self.bind_pattern_to_call_source_tree_inner(
                        &field.pattern,
                        &member_source,
                        merge,
                    );
                }
            }
            ast::PatternKind::Paren(inner)
            | ast::PatternKind::Ref { pattern: inner, .. }
            | ast::PatternKind::Box(inner) => {
                self.bind_pattern_to_call_source_tree_inner(inner, source_prefix, merge);
            }
            ast::PatternKind::Or(patterns) => {
                for pattern in patterns {
                    self.bind_pattern_to_call_source_tree_inner(pattern, source_prefix, merge);
                }
            }
            _ => {}
        }
    }

    fn bind_pattern_to_member_source_tree(
        &mut self,
        pattern: &ast::Pattern,
        expr: &ast::Expr,
        member: &str,
    ) {
        for base in self.call_sources(expr) {
            let source_prefix = format!("{base}.{member}");
            self.bind_pattern_to_call_source_tree(pattern, &source_prefix);
        }
    }

    fn bind_pattern_to_index_source_tree(
        &mut self,
        pattern: &ast::Pattern,
        expr: &ast::Expr,
        index: usize,
    ) {
        for base in self.call_sources(expr) {
            let source_prefix = format!("{base}[{index}]");
            self.bind_pattern_to_call_source_tree(pattern, &source_prefix);
            let wildcard_prefix = format!("{base}[]");
            self.bind_pattern_to_call_source_tree(pattern, &wildcard_prefix);
        }
    }

    fn bind_aggregate_call_sources(&mut self, name: &str, expr: &ast::Expr) {
        let scope_index = self.current_source_binding_scope_index();
        self.bind_aggregate_call_sources_inner(scope_index, name, expr, false);
    }

    fn bind_aggregate_call_sources_in_scope(
        &mut self,
        scope_index: usize,
        name: &str,
        expr: &ast::Expr,
    ) {
        self.bind_aggregate_call_sources_inner(scope_index, name, expr, false);
    }

    fn bind_member_call_sources(&mut self, member_name: &str, sources: Vec<String>, merge: bool) {
        let scope_index = self.current_source_binding_scope_index();
        self.bind_member_call_sources_in_scope(scope_index, member_name, sources, merge);
    }

    fn bind_member_call_sources_in_scope(
        &mut self,
        scope_index: usize,
        member_name: &str,
        sources: Vec<String>,
        merge: bool,
    ) {
        if merge {
            self.merge_call_sources_in_scope(scope_index, member_name, sources);
        } else {
            self.bind_call_sources_in_scope(scope_index, member_name, sources);
        }
    }

    fn bind_direct_expr_member_call_sources(
        &mut self,
        member_name: &str,
        value: &ast::Expr,
        merge: bool,
    ) {
        let scope_index = self.current_source_binding_scope_index();
        self.bind_direct_expr_member_call_sources_in_scope(scope_index, member_name, value, merge);
    }

    fn bind_direct_expr_member_call_sources_in_scope(
        &mut self,
        scope_index: usize,
        member_name: &str,
        value: &ast::Expr,
        merge: bool,
    ) {
        if self.expr_has_bound_call_source_descendants(value) {
            self.bind_member_call_sources_in_scope(scope_index, member_name, Vec::new(), merge);
            for source in self.call_sources(value) {
                self.bind_bound_call_source_tree_in_scope(scope_index, &source, member_name, true);
            }
        } else {
            self.bind_member_call_sources_in_scope(
                scope_index,
                member_name,
                self.call_sources(value),
                merge,
            );
        }
    }

    fn bind_shorthand_member_call_sources(
        &mut self,
        member_name: &str,
        source_name: &str,
        merge: bool,
    ) {
        let scope_index = self.current_source_binding_scope_index();
        self.bind_shorthand_member_call_sources_in_scope(
            scope_index,
            member_name,
            source_name,
            merge,
        );
    }

    fn bind_shorthand_member_call_sources_in_scope(
        &mut self,
        scope_index: usize,
        member_name: &str,
        source_name: &str,
        merge: bool,
    ) {
        if self.has_bound_call_source_descendants(source_name) {
            self.bind_member_call_sources_in_scope(scope_index, member_name, Vec::new(), merge);
            self.bind_bound_call_source_tree_in_scope(scope_index, source_name, member_name, merge);
        } else {
            let sources = self.call_sources_for_name(source_name);
            self.bind_member_call_sources_in_scope(scope_index, member_name, sources, merge);
        }
    }

    fn bind_aggregate_call_sources_inner(
        &mut self,
        scope_index: usize,
        name: &str,
        expr: &ast::Expr,
        merge: bool,
    ) {
        match &expr.kind {
            ExprKind::Tuple(elems) => {
                for (index, elem) in elems.iter().enumerate() {
                    let member_name = format!("{}.{}", name, index);
                    self.bind_direct_expr_member_call_sources_in_scope(
                        scope_index,
                        &member_name,
                        elem,
                        merge,
                    );
                    self.bind_aggregate_call_sources_inner(scope_index, &member_name, elem, merge);
                }
            }
            ExprKind::Array(elems) => {
                let wildcard_name = format!("{}[]", name);
                if !merge {
                    self.bind_member_call_sources_in_scope(
                        scope_index,
                        &wildcard_name,
                        Vec::new(),
                        false,
                    );
                }

                for (index, elem) in elems.iter().enumerate() {
                    self.bind_direct_expr_member_call_sources_in_scope(
                        scope_index,
                        &wildcard_name,
                        elem,
                        true,
                    );
                    let member_name = format!("{}[{}]", name, index);
                    self.bind_direct_expr_member_call_sources_in_scope(
                        scope_index,
                        &member_name,
                        elem,
                        merge,
                    );
                    self.bind_aggregate_call_sources_inner(scope_index, &member_name, elem, merge);
                    self.bind_aggregate_call_sources_inner(scope_index, &wildcard_name, elem, true);
                }
            }
            ExprKind::ArrayRepeat { element, .. } => {
                let member_name = format!("{}[]", name);
                self.bind_direct_expr_member_call_sources_in_scope(
                    scope_index,
                    &member_name,
                    element,
                    merge,
                );
                self.bind_aggregate_call_sources_inner(scope_index, &member_name, element, merge);
            }
            ExprKind::Struct { path, fields, rest } => {
                let explicit_fields: BTreeSet<_> = fields
                    .iter()
                    .map(|field| field.name.as_ref().to_string())
                    .collect();

                if let Some(rest_expr) = rest.as_deref() {
                    let rest_sources = self.call_sources(rest_expr);
                    for field_name in self.named_aggregate_field_names(path) {
                        if explicit_fields.contains(&field_name) {
                            continue;
                        }

                        let member_name = format!("{}.{}", name, field_name);
                        let inherited_sources = rest_sources
                            .iter()
                            .flat_map(|source| {
                                let access_source = format!("{}.{}", source, field_name);
                                self.bound_call_sources_for_access(&access_source)
                            })
                            .collect();
                        self.bind_member_call_sources_in_scope(
                            scope_index,
                            &member_name,
                            inherited_sources,
                            merge,
                        );
                        for source in &rest_sources {
                            let source_member = format!("{}.{}", source, field_name);
                            self.bind_bound_call_source_tree_in_scope(
                                scope_index,
                                &source_member,
                                &member_name,
                                merge,
                            );
                        }
                    }
                }

                for field in fields {
                    let member_name = format!("{}.{}", name, field.name.as_ref());
                    if let Some(value) = field.value.as_deref() {
                        self.bind_direct_expr_member_call_sources_in_scope(
                            scope_index,
                            &member_name,
                            value,
                            merge,
                        );
                        self.bind_aggregate_call_sources_inner(
                            scope_index,
                            &member_name,
                            value,
                            merge,
                        );
                    } else {
                        self.bind_shorthand_member_call_sources_in_scope(
                            scope_index,
                            &member_name,
                            field.name.as_ref(),
                            merge,
                        );
                    }
                }
            }
            ExprKind::Call { func, args }
                if self.is_positional_constructor_call(func, args.len()) =>
            {
                for (index, arg) in args.iter().enumerate() {
                    let member_name = format!("{}.{}", name, index);
                    self.bind_direct_expr_member_call_sources_in_scope(
                        scope_index,
                        &member_name,
                        arg,
                        merge,
                    );
                    self.bind_aggregate_call_sources_inner(scope_index, &member_name, arg, merge);
                }
            }
            ExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                if let Some(expr) = then_branch.tail_expr() {
                    self.bind_aggregate_call_sources_inner(scope_index, name, expr, true);
                }
                if let Some(expr) = else_branch.as_deref() {
                    self.bind_aggregate_call_sources_inner(scope_index, name, expr, true);
                }
            }
            ExprKind::IfLet {
                then_branch,
                else_branch,
                ..
            } => {
                if let Some(expr) = then_branch.tail_expr() {
                    self.bind_aggregate_call_sources_inner(scope_index, name, expr, true);
                }
                if let Some(expr) = else_branch.as_deref() {
                    self.bind_aggregate_call_sources_inner(scope_index, name, expr, true);
                }
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.bind_aggregate_call_sources_inner(scope_index, name, &arm.body, true);
                }
            }
            ExprKind::Block(block) | ExprKind::Unsafe(block) => {
                if let Some(expr) = block.tail_expr() {
                    self.bind_aggregate_call_sources_inner(scope_index, name, expr, merge);
                }
            }
            ExprKind::Paren(inner)
            | ExprKind::Deref(inner)
            | ExprKind::Cast { expr: inner, .. }
            | ExprKind::Ref { expr: inner, .. } => {
                self.bind_aggregate_call_sources_inner(scope_index, name, inner, merge)
            }
            _ => {}
        }
    }

    fn bind_direct_expr_pattern_call_sources(&mut self, pattern: &ast::Pattern, value: &ast::Expr) {
        if matches!(pattern.kind, ast::PatternKind::Ident { .. })
            && self.expr_has_bound_call_source_descendants(value)
        {
            self.bind_pattern_to_call_sources(pattern, Vec::new());
            for source in self.call_sources(value) {
                self.bind_pattern_to_call_source_tree_inner(pattern, &source, true);
            }
        } else {
            self.bind_pattern_call_sources(pattern, value);
        }
    }

    fn bind_shorthand_pattern_call_sources(&mut self, pattern: &ast::Pattern, source_name: &str) {
        if self.has_bound_call_source_descendants(source_name) {
            self.bind_pattern_to_call_sources(pattern, Vec::new());
            self.bind_pattern_to_call_source_tree_inner(pattern, source_name, true);
        } else {
            let sources = self.call_sources_for_name(source_name);
            self.bind_pattern_to_call_sources(pattern, sources);
        }
    }

    fn bind_pattern_call_sources(&mut self, pattern: &ast::Pattern, expr: &ast::Expr) {
        match &pattern.kind {
            ast::PatternKind::Ident {
                name, subpattern, ..
            } => {
                let sources = self.call_sources(expr);
                self.clear_call_source_tree(name.name.as_ref());
                if sources
                    .iter()
                    .any(|source| self.has_bound_call_source_descendants(source))
                {
                    self.bind_call_sources(name.name.as_ref(), Vec::new());
                    for source in &sources {
                        self.bind_bound_call_source_tree(source, name.name.as_ref(), true);
                    }
                } else {
                    self.bind_call_sources(name.name.as_ref(), sources);
                }
                self.bind_aggregate_call_sources(name.name.as_ref(), expr);
                if let Some(subpattern) = subpattern {
                    self.bind_pattern_call_sources(subpattern, expr);
                }
            }
            ast::PatternKind::Tuple(patterns) => {
                if let ExprKind::Tuple(elems) = &expr.kind {
                    for (pattern, elem) in patterns.iter().zip(elems.iter()) {
                        self.bind_direct_expr_pattern_call_sources(pattern, elem);
                    }
                } else {
                    for (index, pattern) in patterns.iter().enumerate() {
                        let sources = self.bound_call_sources_for_member(expr, &index.to_string());
                        self.bind_pattern_to_call_sources(pattern, sources);
                        self.bind_pattern_to_member_source_tree(pattern, expr, &index.to_string());
                    }
                }
            }
            ast::PatternKind::TupleStruct { patterns, .. } => {
                if let ExprKind::Call { func, args } = &expr.kind {
                    if self.is_positional_constructor_call(func, args.len()) {
                        for (pattern, arg) in patterns.iter().zip(args.iter()) {
                            self.bind_direct_expr_pattern_call_sources(pattern, arg);
                        }
                        return;
                    }
                }

                for (index, pattern) in patterns.iter().enumerate() {
                    let sources = self.bound_call_sources_for_member(expr, &index.to_string());
                    self.bind_pattern_to_call_sources(pattern, sources);
                    self.bind_pattern_to_member_source_tree(pattern, expr, &index.to_string());
                }
            }
            ast::PatternKind::Slice(patterns) => {
                if let ExprKind::Array(elems) = &expr.kind {
                    for (pattern, elem) in patterns.iter().zip(elems.iter()) {
                        self.bind_direct_expr_pattern_call_sources(pattern, elem);
                    }
                } else {
                    for (index, pattern) in patterns.iter().enumerate() {
                        let sources = self.bound_call_sources_for_index(expr, index);
                        self.bind_pattern_to_call_sources(pattern, sources);
                        self.bind_pattern_to_index_source_tree(pattern, expr, index);
                    }
                }
            }
            ast::PatternKind::Struct { fields, .. } => {
                if let ExprKind::Struct {
                    fields: expr_fields,
                    rest,
                    ..
                } = &expr.kind
                {
                    for field in fields {
                        if let Some(expr_field) = expr_fields
                            .iter()
                            .find(|expr_field| expr_field.name.name == field.name.name)
                        {
                            if let Some(value) = expr_field.value.as_deref() {
                                self.bind_direct_expr_pattern_call_sources(&field.pattern, value);
                            } else {
                                self.bind_shorthand_pattern_call_sources(
                                    &field.pattern,
                                    field.name.as_ref(),
                                );
                            }
                        } else if let Some(rest_expr) = rest.as_deref() {
                            let sources =
                                self.bound_call_sources_for_member(rest_expr, field.name.as_ref());
                            self.bind_pattern_to_call_sources(&field.pattern, sources);
                            self.bind_pattern_to_member_source_tree(
                                &field.pattern,
                                rest_expr,
                                field.name.as_ref(),
                            );
                        }
                    }
                } else {
                    for field in fields {
                        let sources = self.bound_call_sources_for_member(expr, field.name.as_ref());
                        self.bind_pattern_to_call_sources(&field.pattern, sources);
                        self.bind_pattern_to_member_source_tree(
                            &field.pattern,
                            expr,
                            field.name.as_ref(),
                        );
                    }
                }
            }
            ast::PatternKind::Paren(inner)
            | ast::PatternKind::Ref { pattern: inner, .. }
            | ast::PatternKind::Box(inner) => {
                self.bind_pattern_call_sources(inner, expr);
            }
            _ => {}
        }
    }

    fn lookup_call_source_binding(&self, name: &str) -> Option<&Vec<String>> {
        self.source_bindings
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
    }

    fn ambient_capability_function_type(name: &str) -> Option<Ty> {
        let effect_name = super::capabilities::capability_effect_for_call(name)?;
        if effect_name == super::capabilities::CONSOLE {
            return None;
        }

        let str_ty = Ty::str();
        let bool_ty = Ty::bool();
        let i64_ty = Ty::int(IntTy::I64);
        let unit_ty = Ty::unit();
        let row = super::effects::EffectRow::closed([super::effects::Effect::new(effect_name)]);

        let (params, ret) = match name {
            "read_file" | "read_bytes" => (vec![str_ty.clone()], str_ty.clone()),
            "write_file" | "append_file" => (vec![str_ty.clone(), str_ty.clone()], bool_ty.clone()),
            // Atomic replace and flush (issue #166).
            "rename_file" => (vec![str_ty.clone(), str_ty.clone()], bool_ty.clone()),
            "fsync_file" => (vec![str_ty.clone()], bool_ty.clone()),
            "write_bytes" => (
                vec![str_ty.clone(), str_ty.clone(), i64_ty.clone()],
                bool_ty,
            ),
            // Byte buffers in binary mode: `write_file_bytes(path, &bytes)`.
            "write_file_bytes" | "append_file_bytes" => (
                vec![
                    str_ty.clone(),
                    Ty::reference(None, Mutability::Immutable, Ty::vec(Ty::int(IntTy::U8))),
                ],
                bool_ty.clone(),
            ),
            "read_file_bytes" => (vec![str_ty.clone()], Ty::vec(Ty::int(IntTy::U8))),
            "write_file_at" => (
                vec![
                    str_ty.clone(),
                    i64_ty.clone(),
                    Ty::reference(None, Mutability::Immutable, Ty::vec(Ty::int(IntTy::U8))),
                ],
                bool_ty.clone(),
            ),
            "read_file_at" => (
                vec![str_ty.clone(), i64_ty.clone(), i64_ty.clone()],
                Ty::vec(Ty::int(IntTy::U8)),
            ),
            "remove_file" => (vec![str_ty.clone()], bool_ty.clone()),
            "file_exists" | "is_dir" => (vec![str_ty.clone()], bool_ty),
            "list_dir" => (vec![str_ty.clone()], Ty::vec(str_ty.clone())),
            "file_size" => (vec![str_ty.clone()], i64_ty.clone()),
            "tcp_connect" => (vec![str_ty.clone(), i64_ty.clone()], i64_ty.clone()),
            "tcp_send" => (vec![i64_ty.clone(), str_ty.clone()], i64_ty.clone()),
            "tcp_recv" => (vec![i64_ty.clone()], str_ty.clone()),
            "tcp_close" => (vec![i64_ty.clone()], unit_ty.clone()),
            "exit" | "process_exit" => (vec![i64_ty.clone()], Ty::never()),
            "getenv" => (vec![str_ty.clone()], str_ty.clone()),
            "args_count" => (vec![], i64_ty.clone()),
            "args_get" => (vec![i64_ty.clone()], str_ty.clone()),
            "clock_ms" | "clock_ns" | "time_unix" => (vec![], i64_ty.clone()),
            "random_f64" => (vec![], Ty::float(FloatTy::F64)),
            "model_complete" => (vec![str_ty.clone()], str_ty.clone()),
            "build_vk_init" => (vec![], bool_ty.clone()),
            "build_vk_load_shader_file" | "build_vk_run_compute" => {
                (vec![str_ty.clone()], bool_ty.clone())
            }
            "build_vk_shutdown" => (vec![], unit_ty.clone()),
            "build_vk_create_graphics_pipeline" => {
                (vec![str_ty.clone(), str_ty.clone()], bool_ty.clone())
            }
            "build_vk_set_push_constant_f32" => (
                vec![i64_ty.clone(), Ty::float(FloatTy::F64)],
                unit_ty.clone(),
            ),
            "build_vk_draw_frame" | "build_vk_request_close" => (vec![], unit_ty.clone()),
            "build_vk_should_close" => (vec![], i64_ty.clone()),
            "build_vk_device_name" => (vec![], str_ty),
            // GPU compute workgroup intrinsics (Phase 4a). `workgroupBarrier()`
            // is a void synchronization side effect. `workgroupArray(N)` yields a
            // workgroup-shared scratch array of `N` f32 elements (typed as a
            // fixed-size `[f32; 64]`; the length is fixed to the workgroup size in
            // 4a). Both carry the Gpu effect so they are only legal in a `~Gpu`
            // compute kernel.
            "workgroupBarrier" => (vec![], unit_ty.clone()),
            "workgroupArray" => (
                vec![Ty::int(IntTy::U32)],
                Ty::array(Ty::float(FloatTy::F32), 64),
            ),
            _ => return None,
        };

        Some(Ty::function_with_effects(params, ret, row))
    }

    fn effect_row_from_paths(effects: &[ast::Path]) -> super::effects::EffectRow {
        let mut row = super::effects::EffectRow::empty();
        for effect in effects {
            if let Some(ident) = effect.last_ident() {
                row.add(super::effects::Effect::new(ident.name.as_ref()));
            }
        }
        row
    }

    fn call_source(&self, func: &ast::Expr) -> Option<String> {
        self.call_sources(func).into_iter().next()
    }

    fn trait_object_method_source(&self, bounds: &[Arc<str>], method_name: &str) -> String {
        for trait_name in bounds {
            if let Some(trait_def) = self.ctx.lookup_trait_by_name(trait_name) {
                if trait_def
                    .methods
                    .iter()
                    .any(|method| method.name.as_ref() == method_name)
                {
                    return format!("{}.{}", trait_name, method_name);
                }
            }
        }

        bounds
            .first()
            .map(|trait_name| format!("{}.{}", trait_name, method_name))
            .unwrap_or_else(|| method_name.to_string())
    }

    fn method_call_source(&self, receiver_ty: &Ty, method_name: &str) -> String {
        let base_ty = match &receiver_ty.kind {
            TyKind::Ref(_, _, inner) | TyKind::Ptr(_, inner) => inner.as_ref(),
            _ => receiver_ty,
        };

        match &base_ty.kind {
            TyKind::Adt(def_id, _) => self
                .ctx
                .lookup_type(*def_id)
                .map(|ty| format!("{}.{}", ty.name, method_name))
                .unwrap_or_else(|| method_name.to_string()),
            TyKind::Param(name, _) => format!("{}.{}", name, method_name),
            TyKind::TraitObject(bounds) => self.trait_object_method_source(bounds, method_name),
            _ => method_name.to_string(),
        }
    }

    fn call_sources(&self, func: &ast::Expr) -> Vec<String> {
        match &func.kind {
            ExprKind::Ident(ident) => {
                let mut sources = vec![ident.name.to_string()];
                if let Some(bound_sources) = self.lookup_call_source_binding(ident.name.as_ref()) {
                    sources.extend(bound_sources.iter().cloned());
                }
                Self::dedupe_call_sources(sources)
            }
            ExprKind::Path(path) => vec![path
                .segments
                .iter()
                .map(|segment| segment.ident.name.as_ref())
                .collect::<Vec<_>>()
                .join("::")],
            ExprKind::Field { expr, field } => {
                let access_sources = self
                    .call_sources(expr)
                    .into_iter()
                    .map(|base| format!("{}.{}", base, field.name))
                    .collect();
                self.expand_call_sources_with_bindings(access_sources)
            }
            ExprKind::TupleField { expr, index, .. } => {
                let access_sources = self
                    .call_sources(expr)
                    .into_iter()
                    .map(|base| format!("{}.{}", base, index))
                    .collect();
                self.expand_call_sources_with_bindings(access_sources)
            }
            ExprKind::Index { expr, index } => {
                let access_sources = self
                    .call_sources(expr)
                    .into_iter()
                    .map(|base| {
                        if let Some(index_source) = self.index_source(index) {
                            format!("{}[{}]", base, index_source)
                        } else {
                            format!("{}[]", base)
                        }
                    })
                    .collect();
                self.expand_call_sources_with_bindings(access_sources)
            }
            ExprKind::Closure { .. } => vec!["<closure>".to_string()],
            ExprKind::Async { .. } => vec!["<async>".to_string()],
            ExprKind::Call { func, .. } => self
                .call_sources(func)
                .into_iter()
                .map(|base| format!("{}()", base))
                .collect(),
            ExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                let then_sources = then_branch
                    .tail_expr()
                    .map_or_else(Vec::new, |expr| self.call_sources(expr));
                let else_sources = else_branch
                    .as_deref()
                    .map_or_else(Vec::new, |expr| self.call_sources(expr));
                Self::dedupe_call_sources(then_sources.into_iter().chain(else_sources).collect())
            }
            ExprKind::IfLet {
                then_branch,
                else_branch,
                ..
            } => {
                let then_sources = then_branch
                    .tail_expr()
                    .map_or_else(Vec::new, |expr| self.call_sources(expr));
                let else_sources = else_branch
                    .as_deref()
                    .map_or_else(Vec::new, |expr| self.call_sources(expr));
                Self::dedupe_call_sources(then_sources.into_iter().chain(else_sources).collect())
            }
            ExprKind::Match { arms, .. } => Self::dedupe_call_sources(
                arms.iter()
                    .flat_map(|arm| self.call_sources(&arm.body))
                    .collect(),
            ),
            ExprKind::Block(block) | ExprKind::Unsafe(block) => block
                .tail_expr()
                .map_or_else(Vec::new, |expr| self.call_sources(expr)),
            ExprKind::Paren(inner)
            | ExprKind::Deref(inner)
            | ExprKind::Cast { expr: inner, .. }
            | ExprKind::Ref { expr: inner, .. } => self.call_sources(inner),
            _ => Vec::new(),
        }
    }

    fn dedupe_call_sources(sources: Vec<String>) -> Vec<String> {
        let mut seen = BTreeSet::new();
        sources
            .into_iter()
            .filter(|source| seen.insert(source.clone()))
            .collect()
    }

    fn index_source(&self, index: &ast::Expr) -> Option<String> {
        match &index.kind {
            ExprKind::Literal(AstLiteral::Int { value, .. }) => Some(value.to_string()),
            ExprKind::Paren(inner) => self.index_source(inner),
            ExprKind::Path(path) => Some(
                path.segments
                    .iter()
                    .map(|segment| segment.ident.name.as_ref())
                    .collect::<Vec<_>>()
                    .join("::"),
            ),
            _ => self.call_source(index),
        }
    }

    /// Get a mutable reference to the effect context.
    pub fn effect_ctx_mut(&mut self) -> &mut super::effects::EffectContext {
        &mut self.effect_ctx
    }

    /// Register a user-defined effect so that `perform` and `handle` can
    /// resolve it during inference.
    pub fn register_effect(&mut self, effect: super::effects::EffectDef) {
        self.effect_ctx.register_effect(effect);
    }

    /// Set the expected return type for the current function context.
    ///
    /// When set, `infer_return` will unify the returned expression's type
    /// with this expected type, catching type mismatches inside nested
    /// control flow (e.g. `return` inside `while { if { ... } }`).
    /// Check the body of an `unsafe fn`: the whole body is an unsafe context.
    pub fn set_unsafe_body(&mut self, is_unsafe: bool) {
        self.unsafe_depth = u32::from(is_unsafe);
    }

    pub fn set_return_ty(&mut self, ty: Ty) {
        self.return_ty = Some(ty);
    }

    /// Check if any `return` statement was encountered during inference.
    pub fn has_explicit_return(&self) -> bool {
        self.has_return
    }

    /// After a function body is inferred, write the integer type of each
    /// unannotated `let` into the context so lowering emits the checked type.
    /// `tail` is the body's value type and the declared return type, unified
    /// here (errors ignored; the caller reports them) so a binding whose only
    /// wide use is the tail expression is resolved too.
    ///
    /// Only signed types wider than the `i32` default are recorded. Widening
    /// a signed binding never adds a trap or changes a value that fit before;
    /// narrower and unsigned types keep the lowering's own typing.
    pub fn record_inferred_local_ints(&mut self, tail: Option<(&Ty, &Ty)>) {
        if let Some((body_ty, ret_ty)) = tail {
            let _ = self.unifier.unify(body_ty, ret_ty);
        }
        for (span, ty) in std::mem::take(&mut self.unannotated_lets) {
            match self.apply(&ty).kind {
                TyKind::Int(int_ty) => {
                    self.ctx.record_inferred_local_int(span, int_ty);
                }
                // An unsuffixed integer literal unifies with a float (issue
                // #167): `let mut c = 0;` divided into an f64 checks as f64.
                TyKind::Float(float_ty) => {
                    if matches!(float_ty, FloatTy::F32 | FloatTy::F64) {
                        self.ctx.record_inferred_local_float(span, float_ty);
                    }
                }
                // Still a float literal's variable: it defaults to f64.
                TyKind::Infer(ref infer) if infer.kind == InferKind::Float => {
                    self.ctx.record_inferred_local_float(span, FloatTy::F64);
                }
                TyKind::Adt(def_id, ref args)
                    if args.len() == 1
                        && self
                            .ctx
                            .lookup_type(def_id)
                            .is_some_and(|td| td.name.as_ref() == "Option") =>
                {
                    self.ctx.record_inferred_local_is_option(span);
                    if let TyKind::Int(int_ty) = self.apply(&args[0]).kind {
                        self.ctx.record_inferred_local_option_int(span, int_ty);
                    }
                }
                TyKind::Adt(def_id, ref args)
                    if args.len() == 1
                        && (def_id == DefId::DUMMY
                            || self
                                .ctx
                                .lookup_type(def_id)
                                .is_some_and(|td| td.name.as_ref() == "Vec")) =>
                {
                    let elem = self.apply(&args[0]);
                    let elem_name: Option<Arc<str>> = match &elem.kind {
                        TyKind::Adt(edef, _) => self.ctx.lookup_type(*edef).and_then(|td| {
                            if matches!(
                                td.name.as_ref(),
                                "Vec" | "Option" | "Result" | "HashMap" | "HashSet" | "Box"
                            ) {
                                None
                            } else {
                                Some(td.name.clone())
                            }
                        }),
                        TyKind::Int(IntTy::U8) => Some(Arc::from("u8")),
                        TyKind::Int(IntTy::U16) => Some(Arc::from("u16")),
                        TyKind::Int(IntTy::U32) => Some(Arc::from("u32")),
                        TyKind::Int(IntTy::U64) => Some(Arc::from("u64")),
                        TyKind::Int(IntTy::Usize) => Some(Arc::from("usize")),
                        TyKind::Int(IntTy::I8) => Some(Arc::from("i8")),
                        TyKind::Int(IntTy::I16) => Some(Arc::from("i16")),
                        TyKind::Int(IntTy::I32) => Some(Arc::from("i32")),
                        TyKind::Int(IntTy::I64) => Some(Arc::from("i64")),
                        TyKind::Int(IntTy::Isize) => Some(Arc::from("isize")),
                        TyKind::Float(FloatTy::F32) => Some(Arc::from("f32")),
                        TyKind::Float(FloatTy::F64) => Some(Arc::from("f64")),
                        TyKind::Bool => Some(Arc::from("bool")),
                        TyKind::Char => Some(Arc::from("char")),
                        TyKind::Str => Some(Arc::from("String")),
                        _ => None,
                    };
                    if let Some(name) = elem_name {
                        self.ctx.record_inferred_local_vec_elem(span, name);
                    } else {
                        let resolved_elem = self.apply(&elem);
                        let is_nested_vec = matches!(
                            &resolved_elem.kind,
                            TyKind::Adt(edef, eargs)
                                if eargs.len() == 1
                                    && (*edef == DefId::DUMMY
                                        || self
                                            .ctx
                                            .lookup_type(*edef)
                                            .is_some_and(|td| td.name.as_ref() == "Vec"))
                        );
                        if is_nested_vec {
                            self.ctx.record_inferred_local_vec_ty(span, resolved_elem);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Set well-known type definitions.
    pub fn set_well_known_types(&mut self, types: WellKnownTypes) {
        self.well_known_types = types;
    }

    /// Create a Future<Output = T> type.
    fn make_future_type(
        &self,
        output: Ty,
        effects: &super::effects::EffectRow,
        capability_sources: &BTreeMap<String, BTreeSet<String>>,
        propagated_effect_sources: &BTreeMap<String, BTreeSet<String>>,
    ) -> Ty {
        // Future is represented as a projection type: impl Future<Output = T>
        let mut future = Ty::new(TyKind::Projection {
            trait_ref: Arc::from("Future"),
            item: Arc::from("Output"),
            self_ty: Box::new(Ty::fresh_var()),
            substs: vec![output],
        });
        future.annotations =
            Self::future_effect_annotations(effects, capability_sources, propagated_effect_sources);
        future
    }

    fn future_effect_annotations(
        effects: &super::effects::EffectRow,
        capability_sources: &BTreeMap<String, BTreeSet<String>>,
        propagated_effect_sources: &BTreeMap<String, BTreeSet<String>>,
    ) -> Vec<Arc<str>> {
        let mut names: Vec<_> = effects
            .effects
            .iter()
            .map(|effect| format!("FutureEffect<{}>", effect.name))
            .collect();
        for (effect, sources) in capability_sources {
            for source in sources {
                names.push(Self::future_effect_source_annotation(effect, source));
            }
        }
        for (effect, sources) in propagated_effect_sources {
            for source in sources {
                names.push(Self::future_effect_source_annotation(effect, source));
            }
        }
        names.sort();
        names.dedup();
        names.into_iter().map(Arc::from).collect()
    }

    fn future_effect_row(future_ty: &Ty) -> super::effects::EffectRow {
        let effects = future_ty.annotations.iter().filter_map(|annotation| {
            annotation
                .strip_prefix("FutureEffect<")
                .and_then(|name| name.strip_suffix('>'))
                .map(super::effects::Effect::new)
        });
        super::effects::EffectRow::closed(effects)
    }

    fn future_effect_source_annotation(effect: &str, source: &str) -> String {
        format!("FutureEffectSource|{}|{}", effect, source)
    }

    fn future_effect_source_annotations(future_ty: &Ty) -> BTreeMap<String, BTreeSet<String>> {
        let mut sources = BTreeMap::new();
        for annotation in &future_ty.annotations {
            if let Some(rest) = annotation.strip_prefix("FutureEffectSource|") {
                let mut parts = rest.splitn(2, '|');
                if let (Some(effect), Some(source)) = (parts.next(), parts.next()) {
                    sources
                        .entry(effect.to_string())
                        .or_insert_with(BTreeSet::new)
                        .insert(source.to_string());
                }
            }
        }
        sources
    }

    fn merge_future_effect_annotations(&self, base: &Ty, other: &Ty) -> Ty {
        let mut result = self.apply(base);
        let other = self.apply(other);

        if !Self::same_projection_item(&result, &other, "Future", "Output") {
            return result;
        }

        let mut annotations: BTreeSet<Arc<str>> = result.annotations.iter().cloned().collect();
        annotations.extend(
            other
                .annotations
                .iter()
                .filter(|annotation| {
                    annotation.starts_with("FutureEffect<")
                        || annotation.starts_with("FutureEffectSource|")
                })
                .cloned(),
        );
        result.annotations = annotations.into_iter().collect();
        result
    }

    fn same_projection_item(left: &Ty, right: &Ty, trait_name: &str, item_name: &str) -> bool {
        match (&left.kind, &right.kind) {
            (
                TyKind::Projection {
                    trait_ref: left_trait,
                    item: left_item,
                    ..
                },
                TyKind::Projection {
                    trait_ref: right_trait,
                    item: right_item,
                    ..
                },
            ) => {
                left_trait.as_ref() == trait_name
                    && right_trait.as_ref() == trait_name
                    && left_item.as_ref() == item_name
                    && right_item.as_ref() == item_name
            }
            _ => false,
        }
    }

    /// Create a Range<T> type.
    fn make_range_type(&self, elem_ty: Ty, inclusive: bool) -> Ty {
        let def_id = if inclusive {
            self.well_known_types.range_inclusive
        } else {
            self.well_known_types.range
        };

        if let Some(def_id) = def_id {
            Ty::adt(def_id, vec![elem_ty])
        } else {
            // Fallback: return a fresh variable with the element type constraint
            Ty::fresh_var()
        }
    }

    /// Resolve the Iterator::Item associated type.
    fn resolve_iterator_item(&self, iter_ty: &Ty) -> Ty {
        let is_vec_def = |def_id: DefId| -> bool {
            def_id == DefId::DUMMY
                || super::ty::def_name(def_id).as_deref() == Some("Vec")
                || self
                    .ctx
                    .lookup_type(def_id)
                    .is_some_and(|td| td.name.as_ref() == "Vec")
        };
        if let (Some(ref env), Some(ref builtins)) = (&self.trait_env, &self.builtin_traits) {
            let mut resolver = TraitResolver::new(env);
            if let Ok(item_ty) = resolver.resolve_assoc_type(iter_ty, builtins.iterator, "Item") {
                if !matches!(self.apply(&item_ty).kind, TyKind::Var(_) | TyKind::Infer(_)) {
                    return item_ty;
                }
            }
            // Try IntoIterator
            if let Ok(item_ty) =
                resolver.resolve_assoc_type(iter_ty, builtins.into_iterator, "Item")
            {
                if !matches!(self.apply(&item_ty).kind, TyKind::Var(_) | TyKind::Infer(_)) {
                    return item_ty;
                }
            }
        }
        // Fallback: infer from common patterns
        match &iter_ty.kind {
            TyKind::Array(elem, _) | TyKind::Slice(elem) => {
                // Iterating over array/slice yields references to elements
                Ty::reference(None, Mutability::Immutable, (**elem).clone())
            }
            TyKind::Adt(def_id, args) if is_vec_def(*def_id) && args.len() == 1 => args[0].clone(),
            TyKind::Adt(def_id, args)
                if args.len() == 1
                    && (Some(*def_id) == self.well_known_types.range
                        || Some(*def_id) == self.well_known_types.range_inclusive
                        || self.ctx.lookup_type(*def_id).is_some_and(|td| {
                            matches!(td.name.as_ref(), "Range" | "RangeInclusive")
                        })) =>
            {
                self.apply(&args[0])
            }
            TyKind::Adt(def_id, args) if *def_id == DefId::DUMMY && args.len() == 2 => {
                Ty::tuple(vec![args[0].clone(), args[1].clone()])
            }
            TyKind::Ref(_, mutability, inner) => {
                // Iterating over &[T], &Vec<T>, or &HashMap<K, V>
                match &inner.kind {
                    TyKind::Array(elem, _) | TyKind::Slice(elem) => {
                        Ty::reference(None, *mutability, (**elem).clone())
                    }
                    TyKind::Adt(def_id, args) if is_vec_def(*def_id) && args.len() == 1 => {
                        Ty::reference(None, *mutability, args[0].clone())
                    }
                    TyKind::Adt(def_id, args) if *def_id == DefId::DUMMY && args.len() == 2 => {
                        Ty::tuple(vec![
                            Ty::reference(None, Mutability::Immutable, args[0].clone()),
                            Ty::reference(None, *mutability, args[1].clone()),
                        ])
                    }
                    _ => Ty::fresh_var(),
                }
            }
            _ => Ty::fresh_var(),
        }
    }

    /// Resolve the Try::Output associated type.
    fn resolve_try_output(&self, try_ty: &Ty) -> Option<Ty> {
        if let (Some(ref env), Some(ref builtins)) = (&self.trait_env, &self.builtin_traits) {
            let mut resolver = TraitResolver::new(env);
            if let Ok(output_ty) = resolver.resolve_assoc_type(try_ty, builtins.try_, "Output") {
                return Some(output_ty);
            }
        }
        // Fallback: infer from common patterns (Result<T, E>, Option<T>)
        match &try_ty.kind {
            TyKind::Adt(def_id, substs) => {
                // Check if this is Option<T> or Result<T, E>
                if Some(*def_id) == self.well_known_types.option && !substs.is_empty() {
                    return Some(substs[0].clone());
                }
                if Some(*def_id) == self.well_known_types.result && !substs.is_empty() {
                    return Some(substs[0].clone());
                }
                // Structural fallback: a user-defined enum shaped like Result or
                // Option is tryable too. The corpus defines its own non-generic
                // `enum Result { Ok(i32), Err(i32) }` / `enum Option { Some(i32),
                // None }`, which are plain ADTs (not the well-known def ids and
                // carry no substs), yet the rest of the compiler already treats
                // them as the builtin sum types. Resolve `?`'s Output to the
                // payload of the success variant (`Ok`/`Some`).
                if let Some(type_def) = self.ctx.lookup_type(*def_id) {
                    if let TypeDefKind::Enum(enum_def) = &type_def.kind {
                        if let Some(success) = enum_def
                            .variants
                            .iter()
                            .find(|v| matches!(v.name.as_ref(), "Ok" | "Some"))
                        {
                            if let Some((_, field_ty)) = success.fields.first() {
                                // A generic payload is filled from the type's own
                                // substs by the parameter's index; a concrete
                                // payload (the non-generic corpus enums) is used
                                // directly.
                                if let TyKind::Param(_, idx) = &field_ty.kind {
                                    if let Some(arg) = substs.get(*idx as usize) {
                                        return Some(arg.clone());
                                    }
                                }
                                return Some(field_ty.clone());
                            }
                            // Success variant with no payload → Output is unit.
                            return Some(Ty::unit());
                        }
                    }
                }
                None
            }
            TyKind::Var(_) | TyKind::Infer(_) => Some(Ty::fresh_var()),
            TyKind::Never => Some(Ty::never()),
            TyKind::Error => Some(Ty::error()),
            _ => None,
        }
    }

    /// Resolve the Future::Output associated type.
    fn resolve_future_output(&self, future_ty: &Ty) -> Option<Ty> {
        if let TyKind::Projection {
            trait_ref,
            item,
            substs,
            ..
        } = &future_ty.kind
        {
            if trait_ref.as_ref() == "Future" && item.as_ref() == "Output" {
                if let Some(output_ty) = substs.first() {
                    return Some(output_ty.clone());
                }
            }
        }

        if let (Some(ref env), Some(ref builtins)) = (&self.trait_env, &self.builtin_traits) {
            let mut resolver = TraitResolver::new(env);
            if let Ok(output_ty) = resolver.resolve_assoc_type(future_ty, builtins.future, "Output")
            {
                return Some(output_ty);
            }
        }

        match &future_ty.kind {
            TyKind::Var(_) | TyKind::Infer(_) => Some(Ty::fresh_var()),
            TyKind::Never => Some(Ty::never()),
            TyKind::Error => Some(Ty::error()),
            _ => None,
        }
    }

    /// Look up a method on a type.
    fn lookup_method(&self, ty: &Ty, method_name: &str) -> Option<Ty> {
        if let TyKind::TraitObject(bounds) = &ty.kind {
            for trait_name in bounds {
                if let Some(trait_def) = self.ctx.lookup_trait_by_name(trait_name) {
                    if let Some(method) = trait_def
                        .methods
                        .iter()
                        .find(|method| method.name.as_ref() == method_name)
                    {
                        let receiver_ty = ty.clone();
                        let params: Vec<Ty> = method
                            .sig
                            .params
                            .iter()
                            .skip_while(|(name, _)| name.as_ref() == "self")
                            .map(|(_, pty)| {
                                if matches!(&pty.kind, TyKind::Param(n, _) if n.as_ref() == "Self")
                                    || matches!(&pty.kind, TyKind::Var(_))
                                {
                                    receiver_ty.clone()
                                } else {
                                    pty.clone()
                                }
                            })
                            .collect();
                        let ret = if matches!(&method.sig.ret.kind, TyKind::Param(n, _) if n.as_ref() == "Self")
                        {
                            receiver_ty
                        } else {
                            method.sig.ret.clone()
                        };
                        return Some(Ty::function_with_effects(
                            params,
                            ret,
                            method.sig.effects.clone(),
                        ));
                    }
                }
            }
        }

        if let Some(ref env) = self.trait_env {
            let mut resolver = TraitResolver::new(env);
            if let Some((_, method_def)) = resolver.resolve_method(ty, method_name) {
                // Build function type from method signature
                let params = method_def.sig.params.clone();
                let ret = method_def.sig.return_ty.clone();
                return Some(Ty::function(params, ret));
            }
        }

        // Fallback: look up methods from trait impls registered in the TypeContext.
        // This handles `impl Trait for Type` when the full TraitEnv isn't available.
        if let Some(method) = self.ctx.lookup_trait_method(ty, method_name) {
            // Substitute trait `Self` (`Param("Self", u32::MAX)`) with the
            // concrete receiver type (peeling any reference wrapper) and
            // freshen remaining method-level generic params with one cache.
            let self_concrete = match &ty.kind {
                TyKind::Ref(_, _, inner) => self.apply(inner),
                _ => self.apply(ty),
            };
            let mut cache = std::collections::HashMap::new();
            cache.insert((Arc::from("Self"), u32::MAX), self_concrete);
            // Skip the first parameter (self) since method call inference
            // only counts the explicit arguments, not the receiver.
            let params: Vec<Ty> = method
                .sig
                .params
                .iter()
                .skip_while(|(name, _)| name.as_ref() == "self")
                .map(|(_, ty)| ty.freshen_params_with_cache(&mut cache))
                .collect();
            let ret = method.sig.ret.freshen_params_with_cache(&mut cache);
            return Some(Ty::function_with_effects(
                params,
                ret,
                method.sig.effects.clone(),
            ));
        }

        // Look up inherent methods (impl Type { fn method(...) } without a trait).
        // Extract the type name and generic substitutions from the receiver.
        let (type_def_id, adt_substs) = match &ty.kind {
            TyKind::Adt(def_id, substs) => (Some(*def_id), substs.clone()),
            TyKind::Ref(_, _, inner) => {
                if let TyKind::Adt(def_id, substs) = &inner.kind {
                    (Some(*def_id), substs.clone())
                } else {
                    (None, vec![])
                }
            }
            _ => (None, vec![]),
        };
        if let Some(def_id) = type_def_id {
            let applied_substs: Vec<Ty> = adt_substs.iter().map(|t| self.apply(t)).collect();
            if let Some(method) =
                self.ctx
                    .lookup_inherent_method_for_args(def_id, &applied_substs, method_name)
            {
                // Substitute receiver ADT type params (if any), then freshen any
                // remaining method-level generic params with ONE shared cache so
                // multiple calls to a generic method (e.g. `set_constant_buffer<T>`)
                // are checked independently while keeping params and return linked.
                let mut cache = std::collections::HashMap::new();
                let mut apply = |ty: &Ty| -> Ty {
                    let substituted = if !adt_substs.is_empty() {
                        ty.substitute_params(&adt_substs)
                    } else {
                        ty.clone()
                    };
                    substituted.freshen_params_with_cache(&mut cache)
                };
                let params: Vec<Ty> = method
                    .sig
                    .params
                    .iter()
                    .skip_while(|(name, _)| name.as_ref() == "self")
                    .map(|(_, ty)| apply(ty))
                    .collect();
                let ret = apply(&method.sig.ret);
                return Some(Ty::function_with_effects(
                    params,
                    ret,
                    method.sig.effects.clone(),
                ));
            }
        }

        // Look up methods on type parameters through their trait bounds.
        // For `fn foo<T: Ord + Display>(x: T)`, calling `x.cmp(other)` should
        // resolve through the `Ord` trait's method definitions.
        if let TyKind::Param(ref param_name, _param_idx) = ty.kind {
            if let Some(method) = self.ctx.lookup_param_method(param_name, method_name) {
                let receiver_ty = ty.clone();
                let params: Vec<Ty> = method
                    .sig
                    .params
                    .iter()
                    .skip_while(|(name, _)| name.as_ref() == "self")
                    .map(|(_, pty)| {
                        // Substitute Self with the receiver type.
                        if matches!(&pty.kind, TyKind::Param(n, _) if n.as_ref() == "Self") {
                            receiver_ty.clone()
                        } else {
                            pty.clone()
                        }
                    })
                    .collect();
                // Substitute `-> Self` with the receiver's param type T, while
                // keeping unresolved/generic return types (like `Result<(), E>`)
                // as fresh variables rather than mis-typing them as T.
                let ret = if matches!(&method.sig.ret.kind, TyKind::Param(n, _) if n.as_ref() == "Self")
                {
                    receiver_ty
                } else {
                    method.sig.ret.clone()
                };
                return Some(Ty::function_with_effects(
                    params,
                    ret,
                    method.sig.effects.clone(),
                ));
            }
        }

        None
    }

    /// Evaluate a const expression to get its value (for array sizes, etc.)
    fn eval_const_expr(&self, expr: &ast::Expr) -> Option<usize> {
        match &expr.kind {
            ExprKind::Literal(lit) => match lit {
                AstLiteral::Int { value, .. } => {
                    // Convert the integer value to usize
                    (*value).try_into().ok()
                }
                _ => None,
            },
            ExprKind::Ident(ident) => self.ctx.lookup_const_usize(ident.name.as_ref()),
            ExprKind::Path(path) if path.is_simple() => path
                .last_ident()
                .and_then(|id| self.ctx.lookup_const_usize(id.name.as_ref())),
            ExprKind::Binary { op, left, right } => {
                let left_val = self.eval_const_expr(left)?;
                let right_val = self.eval_const_expr(right)?;
                match op {
                    BinOp::Add => left_val.checked_add(right_val),
                    BinOp::Sub => left_val.checked_sub(right_val),
                    BinOp::Mul => left_val.checked_mul(right_val),
                    BinOp::Div => {
                        if right_val != 0 {
                            Some(left_val / right_val)
                        } else {
                            None
                        }
                    }
                    BinOp::Rem => {
                        if right_val != 0 {
                            Some(left_val % right_val)
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            }
            ExprKind::Paren(inner) => self.eval_const_expr(inner),
            _ => None,
        }
    }

    /// Get collected errors.
    pub fn errors(&self) -> &[TypeErrorWithSpan] {
        &self.errors
    }

    /// Take collected errors.
    pub fn take_errors(&mut self) -> Vec<TypeErrorWithSpan> {
        std::mem::take(&mut self.errors)
    }

    /// Report an error.
    fn error(&mut self, error: TypeError, span: Span) {
        self.errors.push(TypeErrorWithSpan::new(error, span));
    }

    /// Apply the current substitution to a type.
    pub fn apply(&self, ty: &Ty) -> Ty {
        self.unifier.apply(ty)
    }

    /// Unify two types.
    fn unify(&mut self, t1: &Ty, t2: &Ty, span: Span) -> TypeResult<()> {
        match self.unifier.unify(t1, t2) {
            Ok(()) => Ok(()),
            Err(TypeError::TypeMismatch {
                ref expected,
                ref found,
            }) => {
                // When ADT types mismatch by DefId, check if they match by name.
                // This handles cases where the same struct gets different DefIds
                // due to registration order (e.g., vec3 from builtins vs user code).
                if let (TyKind::Adt(d1, _), TyKind::Adt(d2, _)) = (&expected.kind, &found.kind) {
                    if d1 != d2 {
                        let name1 = self.ctx.lookup_type(*d1).map(|t| t.name.clone());
                        let name2 = self.ctx.lookup_type(*d2).map(|t| t.name.clone());
                        if name1.is_some() && name1 == name2 {
                            return Ok(()); // Same type by name - allow it
                        }
                    }
                }
                // Allow float array literals to coerce to built-in vector/matrix
                // types (`[f; 2] -> vec2`, `[f; 3] -> vec3`, `[f; 4] -> vec4`,
                // `[[f; 4]; 4] -> mat4`).
                let is_float_like = |ty: &Ty| {
                    matches!(
                        &ty.kind,
                        TyKind::Float(_)
                            | TyKind::Infer(InferTy {
                                kind: InferKind::Float,
                                ..
                            })
                    )
                };
                let vec_array_match = |adt_id: DefId, arr_ty: &Ty| -> bool {
                    let Some(td) = self.ctx.lookup_type(adt_id) else {
                        return false;
                    };
                    match (td.name.as_ref(), &arr_ty.kind) {
                        ("vec2", TyKind::Array(el, 2))
                        | ("vec3", TyKind::Array(el, 3))
                        | ("vec4", TyKind::Array(el, 4)) => is_float_like(el),
                        ("mat4", TyKind::Array(row, 4)) => {
                            matches!(&row.kind, TyKind::Array(el, 4) if is_float_like(el))
                        }
                        _ => false,
                    }
                };
                if let (TyKind::Adt(d, _), arr) | (arr, TyKind::Adt(d, _)) =
                    (&expected.kind, &found.kind)
                {
                    if vec_array_match(*d, &Ty::new(arr.clone())) {
                        return Ok(());
                    }
                }
                let e = TypeError::TypeMismatch {
                    expected: expected.clone(),
                    found: found.clone(),
                };
                self.error(e.clone(), span);
                Err(e)
            }
            Err(e) => {
                self.error(e.clone(), span);
                Err(e)
            }
        }
    }

    /// Like `unify`, but for an argument-passing position: a `&mut T`
    /// argument may satisfy a `&T` parameter (mutable-to-shared reborrow).
    /// The relaxation is outermost-only; inner mutability and every
    /// non-argument position stay invariant via `unify`.
    fn coerce_arg(&mut self, param: &Ty, arg: &Ty, span: Span) -> TypeResult<()> {
        let p = self.apply(param);
        let a = self.apply(arg);
        if let (
            TyKind::Ref(_, Mutability::Immutable, p_inner),
            TyKind::Ref(_, Mutability::Mutable, a_inner),
        ) = (&p.kind, &a.kind)
        {
            return self.unify(p_inner, a_inner, span);
        }
        // Auto-deref `&&T` -> `&T` in argument position (e.g. `for x in &[&T]`).
        if let (TyKind::Ref(_, Mutability::Immutable, _), TyKind::Ref(_, _, a_outer)) =
            (&p.kind, &a.kind)
        {
            let a_outer_applied = self.apply(a_outer);
            if matches!(a_outer_applied.kind, TyKind::Ref(_, _, _)) {
                return self.coerce_arg(&p, &a_outer_applied, span);
            }
        }
        // Coerce `&Buffer<T>` / `&mut Buffer<T>` / `&Vec<T>` / `&mut Vec<T>` -> `&[T]` / `&mut [T]`.
        if let (TyKind::Ref(_, pm, p_inner), TyKind::Ref(_, am, a_inner)) = (&p.kind, &a.kind) {
            if *pm == Mutability::Immutable || *am == Mutability::Mutable {
                let p_in = self.apply(p_inner);
                let a_in = self.apply(a_inner);
                if let (TyKind::Slice(pe), TyKind::Adt(did, args)) = (&p_in.kind, &a_in.kind) {
                    if args.len() == 1
                        && (*did == DefId::DUMMY
                            || self
                                .ctx
                                .lookup_type(*did)
                                .is_some_and(|td| matches!(td.name.as_ref(), "Vec" | "Buffer")))
                    {
                        return self.unify(pe, &args[0], span);
                    }
                }
            }
        }
        self.unify(param, arg, span)
    }

    // =========================================================================
    // EXPRESSION INFERENCE
    // =========================================================================

    /// Infer the type of an expression.
    pub fn infer_expr(&mut self, expr: &ast::Expr) -> Ty {
        match &expr.kind {
            ExprKind::Literal(lit) => self.infer_literal(lit),
            ExprKind::Ident(ident) => self.infer_ident(ident, expr.span),
            ExprKind::Path(path) => self.infer_path(path, expr.span),

            ExprKind::Tuple(elems) => self.infer_tuple(elems),
            ExprKind::Array(elems) => self.infer_array(elems, expr.span),
            ExprKind::ArrayRepeat { element, count } => {
                self.infer_array_repeat(element, count, expr.span)
            }

            ExprKind::Unary { op, expr: inner } => self.infer_unary(*op, inner, expr.span),
            ExprKind::Binary { op, left, right } => self.infer_binary(*op, left, right, expr.span),
            ExprKind::Assign { op, target, value } => {
                self.infer_assign(*op, target, value, expr.span)
            }

            ExprKind::Field { expr: inner, field } => self.infer_field(inner, field, expr.span),
            ExprKind::TupleField {
                expr: inner, index, ..
            } => self.infer_tuple_field(inner, *index, expr.span),
            ExprKind::Index { expr: inner, index } => self.infer_index(inner, index, expr.span),

            ExprKind::Call { func, args } => self.infer_call(func, args, expr.span),
            ExprKind::MethodCall {
                receiver,
                method,
                generics,
                args,
            } if method.name.as_ref() == "parse" && args.is_empty() => {
                self.infer_string_parse(receiver, method, generics, expr.span)
            }
            ExprKind::MethodCall {
                receiver,
                method,
                generics: _,
                args,
            } => self.infer_method_call(receiver, method, args, expr.span),

            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => self.infer_if(condition, then_branch, else_branch.as_deref(), expr.span),
            ExprKind::IfLet {
                pattern,
                expr: scrutinee,
                then_branch,
                else_branch,
            } => self.infer_if_let(
                pattern,
                scrutinee,
                then_branch,
                else_branch.as_deref(),
                expr.span,
            ),
            ExprKind::Match { scrutinee, arms } => self.infer_match(scrutinee, arms, expr.span),
            ExprKind::Loop { body, label } => self.infer_loop(body, label.as_ref()),
            ExprKind::While {
                condition,
                body,
                label,
            } => self.infer_while(condition, body, label.as_ref()),
            ExprKind::For {
                pattern,
                iter,
                body,
                label,
            } => self.infer_for(pattern, iter, body, label.as_ref(), expr.span),

            ExprKind::Block(block) => self.infer_block(block),
            ExprKind::Unsafe(block) => {
                self.unsafe_depth += 1;
                let ty = self.infer_block(block);
                self.unsafe_depth -= 1;
                ty
            }
            ExprKind::Async { body, .. } => {
                // Async blocks return impl Future<Output = T>
                let outer_effects = self.current_effects.clone();
                let outer_capability_sources = self.capability_sources.clone();
                let outer_propagated_effect_sources = self.propagated_effect_sources.clone();
                self.current_effects = super::effects::EffectRow::empty();
                self.capability_sources = BTreeMap::new();
                self.propagated_effect_sources = BTreeMap::new();

                let body_ty = self.infer_block(body);
                let async_effects = self.current_effects.clone();
                let async_capability_sources = self.capability_sources.clone();
                let async_propagated_effect_sources = self.propagated_effect_sources.clone();

                self.current_effects = outer_effects;
                self.capability_sources = outer_capability_sources;
                self.propagated_effect_sources = outer_propagated_effect_sources;

                // Wrap the body type in a Future projection
                self.make_future_type(
                    body_ty,
                    &async_effects,
                    &async_capability_sources,
                    &async_propagated_effect_sources,
                )
            }

            ExprKind::Return(value) => self.infer_return(value.as_deref(), expr.span),
            ExprKind::Break { value, label } => {
                self.infer_break(value.as_deref(), label.as_ref(), expr.span)
            }
            ExprKind::Continue { label } => self.infer_continue(label.as_ref(), expr.span),

            ExprKind::Closure {
                params,
                return_type,
                body,
                ..
            } => self.infer_closure(params, return_type.as_deref(), body, expr.span),

            ExprKind::Cast { expr: inner, ty } => self.infer_cast(inner, ty, expr.span),
            ExprKind::Ref {
                mutability,
                expr: inner,
            } => self.infer_ref(*mutability, inner),
            ExprKind::Deref(inner) => self.infer_deref(inner, expr.span),

            ExprKind::Range {
                start,
                end,
                inclusive,
            } => self.infer_range(start.as_deref(), end.as_deref(), *inclusive, expr.span),

            ExprKind::Try(inner) => self.infer_try(inner, expr.span),
            ExprKind::Await(inner) => self.infer_await(inner, expr.span),

            ExprKind::Struct { path, fields, rest } => {
                self.infer_struct(path, fields, rest.as_deref(), expr.span)
            }

            ExprKind::Paren(inner) => self.infer_expr(inner),
            ExprKind::Error => Ty::error(),

            // While let loops
            ExprKind::WhileLet {
                pattern,
                expr,
                body,
                label,
            } => self.infer_while_let(pattern, expr, body, label.as_ref()),

            // Type ascription: `expr: Type`
            ExprKind::TypeAscription { expr: inner, ty } => {
                let inferred = self.infer_expr(inner);
                let expected = self.lower_type(ty);
                let _ = self.unify(&inferred, &expected, expr.span);
                self.apply(&expected)
            }

            // Macro invocations - return fresh var (macro expansion happens earlier)
            ExprKind::Macro { path, tokens, .. } => {
                let macro_name = path.segments.last().map(|s| s.ident.as_str()).unwrap_or("");
                self.record_macro_capability(macro_name);
                self.record_macro_token_capabilities(tokens);
                self.check_format_macro_first_arg(macro_name, tokens, expr.span);
                self.check_macro_args(macro_name, tokens);
                if macro_name == "env" {
                    // `env!` lowers to a string holding the variable's value.
                    Ty::str()
                } else if macro_name == "matches" {
                    Ty::bool()
                } else if macro_name == "vec" {
                    Ty::vec(Ty::fresh_var())
                } else {
                    Ty::fresh_var()
                }
            }

            // BuildLang AI extensions
            ExprKind::AIQuery { prompt, options } => {
                // AI queries return a String or structured response
                let _ = self.infer_expr(prompt);
                for (_, opt_expr) in options {
                    let _ = self.infer_expr(opt_expr);
                }
                Ty::str()
            }

            ExprKind::AIInfer { expr: inner, ty } => {
                // AI inference attempts to produce a value of the given type
                let _ = self.infer_expr(inner);
                self.lower_type(ty)
            }

            // Effect handling
            ExprKind::Handle {
                effect,
                body,
                handlers,
            } => self.infer_handle(effect, body, handlers, expr.span),

            ExprKind::Resume(value) => {
                if !self
                    .resume_tails
                    .as_ref()
                    .is_some_and(|t| t.contains(&expr.span))
                {
                    self.error(TypeError::UnsupportedConstruct { construct: "resume outside tail position".to_string(), detail: "`resume(value)` must be the last thing a handler clause does, as in `Ask.ask() => |resume| { resume(4) }`; resuming from anywhere else needs full one-shot continuations, which are not implemented yet".to_string() }, expr.span);
                }
                // Resume transfers control back to the handler's continuation.
                // The value passed to resume must match the operation's return type.
                if let Some(val) = value {
                    let _ = self.infer_expr(val);
                }
                // Resume itself diverges from the handler clause's perspective.
                Ty::never()
            }

            ExprKind::Perform {
                effect,
                operation,
                args,
            } => self.infer_perform(effect, operation, args, expr.span),
        }
    }

    /// Check an expression against an expected type.
    pub fn check_expr(&mut self, expr: &ast::Expr, expected: &Ty) -> Ty {
        let error_count = self.errors.len();
        let inferred = self.infer_expr(expr);
        if let Err(_) = self.unify(&inferred, expected, expr.span) {
            // Error already recorded
        }
        if self.errors.len() == error_count {
            let expected = self.apply(expected);
            self.check_const_integer_expr(expr, &expected, expr.span);
        }
        self.apply(&inferred)
    }

    fn check_contextual_integer_arg_expr(&mut self, arg: &ast::Expr, param: &Ty) {
        let param = self.apply(param);
        if matches!(param.kind, TyKind::Int(_)) {
            self.check_const_integer_expr(arg, &param, arg.span);
        }
    }

    // =========================================================================
    // LITERAL INFERENCE
    // =========================================================================

    fn int_suffix_ty(suffix: ast::IntSuffix) -> IntTy {
        match suffix {
            ast::IntSuffix::I8 => IntTy::I8,
            ast::IntSuffix::I16 => IntTy::I16,
            ast::IntSuffix::I32 => IntTy::I32,
            ast::IntSuffix::I64 => IntTy::I64,
            ast::IntSuffix::I128 => IntTy::I128,
            ast::IntSuffix::Isize => IntTy::Isize,
            ast::IntSuffix::U8 => IntTy::U8,
            ast::IntSuffix::U16 => IntTy::U16,
            ast::IntSuffix::U32 => IntTy::U32,
            ast::IntSuffix::U64 => IntTy::U64,
            ast::IntSuffix::U128 => IntTy::U128,
            ast::IntSuffix::Usize => IntTy::Usize,
        }
    }

    fn int_suffix_str(suffix: ast::IntSuffix) -> &'static str {
        match suffix {
            ast::IntSuffix::I8 => "i8",
            ast::IntSuffix::I16 => "i16",
            ast::IntSuffix::I32 => "i32",
            ast::IntSuffix::I64 => "i64",
            ast::IntSuffix::I128 => "i128",
            ast::IntSuffix::Isize => "isize",
            ast::IntSuffix::U8 => "u8",
            ast::IntSuffix::U16 => "u16",
            ast::IntSuffix::U32 => "u32",
            ast::IntSuffix::U64 => "u64",
            ast::IntSuffix::U128 => "u128",
            ast::IntSuffix::Usize => "usize",
        }
    }

    fn literal_label(value: u128, suffix: Option<ast::IntSuffix>) -> String {
        match suffix {
            Some(suffix) => format!("{}{}", value, Self::int_suffix_str(suffix)),
            None => value.to_string(),
        }
    }

    fn int_ty_bits(int_ty: IntTy) -> u32 {
        int_ty.bit_width().unwrap_or(64)
    }

    fn signed_bounds(int_ty: IntTy) -> (i128, i128) {
        let bits = Self::int_ty_bits(int_ty);
        if bits >= 128 {
            (i128::MIN, i128::MAX)
        } else {
            let max = (1i128 << (bits - 1)) - 1;
            let min = -(1i128 << (bits - 1));
            (min, max)
        }
    }

    fn unsigned_max(int_ty: IntTy) -> u128 {
        let bits = Self::int_ty_bits(int_ty);
        if bits >= 128 {
            u128::MAX
        } else {
            (1u128 << bits) - 1
        }
    }

    fn int_literal_fits_ty(value: u128, int_ty: IntTy) -> bool {
        if int_ty.is_signed() {
            let (_, max) = Self::signed_bounds(int_ty);
            value <= max as u128
        } else {
            value <= Self::unsigned_max(int_ty)
        }
    }

    /// The value of `expr` when it is an integer literal, parentheses aside.
    fn int_literal_of(expr: &ast::Expr) -> Option<u128> {
        match &expr.kind {
            ExprKind::Literal(AstLiteral::Int { value, .. }) => Some(*value),
            ExprKind::Paren(inner) => Self::int_literal_of(inner),
            _ => None,
        }
    }

    /// Whether `value` is one above the maximum of the signed type `int_ty`,
    /// so that its negation is exactly the minimum (`128` for `i8`).
    fn is_signed_min_magnitude(value: u128, int_ty: IntTy) -> bool {
        int_ty.is_signed() && value == Self::signed_bounds(int_ty).1 as u128 + 1
    }

    fn check_literal_range(&mut self, value: u128, suffix: Option<ast::IntSuffix>, span: Span) {
        if let Some(suffix) = suffix {
            let int_ty = Self::int_suffix_ty(suffix);
            if self.negated_literal && Self::is_signed_min_magnitude(value, int_ty) {
                return;
            }
            if !Self::int_literal_fits_ty(value, int_ty) {
                self.error(
                    TypeError::IntegerLiteralOutOfRange {
                        literal: Self::literal_label(value, Some(suffix)),
                        ty: int_ty.to_string(),
                    },
                    span,
                );
            }
        }
    }

    fn eval_const_integer_expr(expr: &ast::Expr, int_ty: IntTy) -> ConstIntegerEval {
        match &expr.kind {
            ExprKind::Literal(AstLiteral::Int { value, suffix, .. }) => {
                if !Self::int_literal_fits_ty(*value, int_ty) {
                    return ConstIntegerEval::LiteralOutOfRange {
                        literal: Self::literal_label(*value, *suffix),
                    };
                }
                if int_ty.is_signed() {
                    ConstIntegerEval::Value(ConstInteger::Signed(*value as i128))
                } else {
                    ConstIntegerEval::Value(ConstInteger::Unsigned(*value))
                }
            }
            ExprKind::Paren(inner) => Self::eval_const_integer_expr(inner, int_ty),
            ExprKind::Unary {
                op: UnaryOp::Neg,
                expr: inner,
            } => {
                // The minimum of a signed type, written as a negated literal.
                if Self::int_literal_of(inner)
                    .is_some_and(|v| Self::is_signed_min_magnitude(v, int_ty))
                {
                    let (min, _) = Self::signed_bounds(int_ty);
                    return ConstIntegerEval::Value(ConstInteger::Signed(min));
                }
                let Some(value) = Self::eval_const_integer_expr(inner, int_ty).value() else {
                    return match Self::eval_const_integer_expr(inner, int_ty) {
                        ConstIntegerEval::Overflow { op } => ConstIntegerEval::Overflow { op },
                        ConstIntegerEval::LiteralOutOfRange { literal } => {
                            ConstIntegerEval::LiteralOutOfRange { literal }
                        }
                        _ => ConstIntegerEval::NonConst,
                    };
                };
                if int_ty.is_signed() {
                    let ConstInteger::Signed(value) = value else {
                        return ConstIntegerEval::NonConst;
                    };
                    let Some(negated) = value.checked_neg() else {
                        return ConstIntegerEval::Overflow {
                            op: "unary `-`".to_string(),
                        };
                    };
                    let (min, max) = Self::signed_bounds(int_ty);
                    if negated < min || negated > max {
                        ConstIntegerEval::Overflow {
                            op: "unary `-`".to_string(),
                        }
                    } else {
                        ConstIntegerEval::Value(ConstInteger::Signed(negated))
                    }
                } else {
                    let ConstInteger::Unsigned(value) = value else {
                        return ConstIntegerEval::NonConst;
                    };
                    if value == 0 {
                        ConstIntegerEval::Value(ConstInteger::Unsigned(0))
                    } else {
                        ConstIntegerEval::Overflow {
                            op: "unary `-`".to_string(),
                        }
                    }
                }
            }
            ExprKind::Binary { op, left, right }
                if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) =>
            {
                let left_eval = Self::eval_const_integer_expr(left, int_ty);
                let right_eval = Self::eval_const_integer_expr(right, int_ty);
                match (left_eval, right_eval) {
                    (
                        ConstIntegerEval::Value(ConstInteger::Signed(left)),
                        ConstIntegerEval::Value(ConstInteger::Signed(right)),
                    ) if int_ty.is_signed() => {
                        let result = match op {
                            BinOp::Add => left.checked_add(right),
                            BinOp::Sub => left.checked_sub(right),
                            BinOp::Mul => left.checked_mul(right),
                            _ => unreachable!(),
                        };
                        let Some(result) = result else {
                            return ConstIntegerEval::Overflow {
                                op: format!("`{}`", op.as_str()),
                            };
                        };
                        let (min, max) = Self::signed_bounds(int_ty);
                        if result < min || result > max {
                            ConstIntegerEval::Overflow {
                                op: format!("`{}`", op.as_str()),
                            }
                        } else {
                            ConstIntegerEval::Value(ConstInteger::Signed(result))
                        }
                    }
                    (
                        ConstIntegerEval::Value(ConstInteger::Unsigned(left)),
                        ConstIntegerEval::Value(ConstInteger::Unsigned(right)),
                    ) if !int_ty.is_signed() => {
                        let result = match op {
                            BinOp::Add => left.checked_add(right),
                            BinOp::Sub => left.checked_sub(right),
                            BinOp::Mul => left.checked_mul(right),
                            _ => unreachable!(),
                        };
                        let Some(result) = result else {
                            return ConstIntegerEval::Overflow {
                                op: format!("`{}`", op.as_str()),
                            };
                        };
                        if result > Self::unsigned_max(int_ty) {
                            ConstIntegerEval::Overflow {
                                op: format!("`{}`", op.as_str()),
                            }
                        } else {
                            ConstIntegerEval::Value(ConstInteger::Unsigned(result))
                        }
                    }
                    (ConstIntegerEval::Overflow { op }, _)
                    | (_, ConstIntegerEval::Overflow { op }) => ConstIntegerEval::Overflow { op },
                    (ConstIntegerEval::LiteralOutOfRange { literal }, _)
                    | (_, ConstIntegerEval::LiteralOutOfRange { literal }) => {
                        ConstIntegerEval::LiteralOutOfRange { literal }
                    }
                    _ => ConstIntegerEval::NonConst,
                }
            }
            _ => ConstIntegerEval::NonConst,
        }
    }

    fn check_const_integer_expr(&mut self, expr: &ast::Expr, expected: &Ty, span: Span) {
        let expected = self.apply(expected);
        let TyKind::Int(int_ty) = expected.kind else {
            return;
        };
        match Self::eval_const_integer_expr(expr, int_ty) {
            ConstIntegerEval::Overflow { op } => self.error(
                TypeError::IntegerOverflow {
                    op,
                    ty: int_ty.to_string(),
                },
                span,
            ),
            ConstIntegerEval::LiteralOutOfRange { literal } => self.error(
                TypeError::IntegerLiteralOutOfRange {
                    literal,
                    ty: int_ty.to_string(),
                },
                span,
            ),
            ConstIntegerEval::Value(_) | ConstIntegerEval::NonConst => {}
        }
    }

    fn infer_literal(&mut self, lit: &AstLiteral) -> Ty {
        match lit {
            AstLiteral::Int { suffix, value, .. } => {
                if let Some(suffix) = suffix {
                    self.check_literal_range(*value, Some(*suffix), Span::dummy());
                    Ty::int(Self::int_suffix_ty(*suffix))
                } else if *value > i64::MAX as u128 + u128::from(self.negated_literal) {
                    // Exceeds i64 -> must be i128 (would silently truncate otherwise).
                    Ty::int(IntTy::I128)
                } else if *value > i32::MAX as u128 + u128::from(self.negated_literal) {
                    // Exceeds i32 -> widen to i64 instead of defaulting to i32,
                    // which would silently truncate (money in cents, 64-bit hashes).
                    Ty::int(IntTy::I64)
                } else {
                    // Fits i32 - keep the integer inference variable (default i32).
                    Ty::new(TyKind::Infer(InferTy {
                        var: TyVarId::fresh(),
                        kind: InferKind::Int,
                    }))
                }
            }
            AstLiteral::Float { suffix, .. } => {
                if let Some(suffix) = suffix {
                    match suffix {
                        ast::FloatSuffix::F16 => Ty::float(FloatTy::F32), // Map f16 to f32
                        ast::FloatSuffix::F32 => Ty::float(FloatTy::F32),
                        ast::FloatSuffix::F64 => Ty::float(FloatTy::F64),
                    }
                } else {
                    // Float literal without suffix - create inference variable
                    Ty::new(TyKind::Infer(InferTy {
                        var: TyVarId::fresh(),
                        kind: InferKind::Float,
                    }))
                }
            }
            AstLiteral::Bool(_) => Ty::bool(),
            AstLiteral::Char(_) => Ty::char(),
            AstLiteral::Byte(_) => Ty::int(IntTy::U8),
            AstLiteral::Str { .. } => {
                // String literals have type str (owned).
                // At the C level all strings are BuildString, so using the
                // owned str type lets method calls like char_at, substring,
                // contains, etc. pass type-checking without a workaround.
                Ty::str()
            }
            AstLiteral::ByteStr { value, .. } => {
                // Byte string literals have type &'static [u8; N]
                Ty::reference(
                    Some(Lifetime::static_lifetime()),
                    Mutability::Immutable,
                    Ty::array(Ty::int(IntTy::U8), value.len()),
                )
            }
        }
    }

    // =========================================================================
    // IDENTIFIER AND PATH INFERENCE
    // =========================================================================

    fn infer_ident(&mut self, ident: &ast::Ident, span: Span) -> Ty {
        let name = ident.name.as_ref();
        // A name with 2+ overloaded definitions cannot be used as a bare value:
        // multiple dispatch needs a call with arguments to pick a method. (Call
        // sites go through `infer_call` before reaching here, so this only fires
        // for genuine value-position references.)
        if let Some(count) = self.ctx.method_candidates(name).map(|c| c.len()) {
            if count > 1 {
                self.error(
                    TypeError::AmbiguousFunctionReference {
                        name: ident.name.to_string(),
                        count,
                    },
                    span,
                );
                return Ty::error();
            }
        }
        // Prelude value constructors (`Some`, `None`, `Ok`, `Err`) must be
        // instantiated fresh at every occurrence. The prelude registers each as
        // a single shared variable (check.rs); returning that binding directly
        // lets the first use in a body bind the variable and then poison every
        // later use with a different type argument, so `Some(a_string)` followed
        // by `Some(a_struct)` in one function wrongly conflicts. Option and
        // Result are not registered as ADTs (an `Option<T>` annotation itself
        // lowers to a fresh variable), so the most precise type available is a
        // fresh functional shape per occurrence: this removes the cross-site
        // poisoning without adding constraints the rest of the checker cannot
        // yet honour. `Some`/`Ok`/`Err` take exactly one argument; `None` is a
        // value.
        match name {
            "Some" | "Ok" | "Err" => {
                return Ty::function(vec![Ty::fresh_var()], Ty::fresh_var());
            }
            "None" => {
                return Ty::fresh_var();
            }
            _ => {}
        }
        if let Some(ty) = self.ctx.lookup_var(name) {
            if self.ctx.binds_at_module_scope(name) {
                self.ctx.record_module_ref(name, span.start.0, span.end.0);
            }
            self.ctx.set_ref_in_call(false);
            if self.ctx.is_foreign_static(name) {
                self.current_effects
                    .add(super::effects::Effect::new(super::capabilities::FOREIGN));
                self.record_capability_source(super::capabilities::FOREIGN, name);
            }
            // No-cloning: a by-value use (borrow_depth == 0) of a linear local
            // consumes it; a second consume is an error.
            if self.borrow_depth == 0 {
                self.consume_linear(name, span);
            }
            // A reference to a top-level generic function (not a local that
            // shadows it) instantiates the function's type parameters afresh,
            // so `pick(1, 2)` and `pick("x", "y")` are checked independently.
            if self
                .ctx
                .generic_function_type(name)
                .is_some_and(|g| *g == ty)
            {
                return ty.freshen_params();
            }
            ty
        } else {
            // Check if this is a known builtin (math functions, vector constructors, I/O)
            // `Self` in value position resolves to the enclosing impl's self type,
            // e.g. a unit-struct constructor `Self` or tuple-struct constructor `Self(x)`.
            if name == "Self" {
                if let Some(self_ty) = self.ctx.get_self_ty().cloned() {
                    if let TyKind::Adt(def_id, substs) = &self_ty.kind {
                        if let Some(type_def) = self.ctx.lookup_type(*def_id) {
                            if let TypeDefKind::Struct(struct_def) = &type_def.kind {
                                if struct_def.is_tuple {
                                    let field_tys: Vec<Ty> = struct_def
                                        .fields
                                        .iter()
                                        .map(|(_, fty)| {
                                            if !substs.is_empty() {
                                                fty.substitute_params(substs)
                                            } else {
                                                fty.clone()
                                            }
                                        })
                                        .collect();
                                    return Ty::function(field_tys, self_ty);
                                }
                            }
                        }
                    }
                    return self_ty;
                }
            }
            if let Some(ty) = Self::ambient_capability_function_type(name) {
                return ty;
            }
            // GPU compute built-in thread-index variables resolve to `uvec3`
            // (x/y/z: u32), registered in `register_builtin_vec_types`. This lets
            // `gl_GlobalInvocationID.x` type-check to a u32 index; the SPIR-V
            // backend wires the actual GlobalInvocationId built-in.
            if matches!(
                name,
                "gl_GlobalInvocationID"
                    | "gl_LocalInvocationID"
                    // Both the SPIR-V-style (`gl_WorkgroupID`) and GLSL-style
                    // (`gl_WorkGroupID`) spellings resolve, matching the two
                    // spellings the SPIR-V backend's `lower_field` intercept
                    // accepts for the WorkgroupId built-in.
                    | "gl_WorkgroupID"
                    | "gl_WorkGroupID"
            ) {
                if let Some(type_def) = self.ctx.lookup_type_by_name("uvec3") {
                    return Ty::adt(type_def.def_id, Vec::new());
                }
            }
            let is_builtin = matches!(
                name,
                // The maths functions and constants are in `math_names`.
                // Vector constructors
                "vec2" | "vec3" | "vec4" | "mat4" |
                // Matrix builtins
                "mat4_identity" | "mat4_translate" | "mat4_scale" | "mat4_perspective" |
                // Texture sampling builtins
                "texture_sample" | "tex2d" | "tex2d_depth" |
                // I/O builtins
                "read_file" | "write_file" | "file_exists" | "exit" |
                // CLI / stdin builtins
                "args_count" | "args_get" |
                "read_line" | "read_all" | "stdin_is_pipe" |
                // Process builtins
                "process_exit" |
                // Directory traversal builtins
                "list_dir" | "is_dir" | "file_size" |
                // String vec builtins
                "vec_new_str" | "vec_push_str" | "vec_get_str" |
                // TCP socket builtins
                "tcp_connect" | "tcp_send" | "tcp_recv" | "tcp_close" |
                // Environment variable builtins
                "getenv" |
                // Clock / time builtins
                "clock_ms" | "clock_ns" | "time_unix" |
                // Seeded random builtin
                "random_f64" |
                // Model-call builtin
                "model_complete" |
                // Vec builtins
                "vec_new" | "vec_push" | "vec_get" | "vec_len" | "vec_pop" |
                "vec_new_f64" | "vec_push_f64" | "vec_get_f64" | "vec_pop_f64" |
                "vec_new_i64" | "vec_push_i64" | "vec_get_i64" | "vec_pop_i64" |
                // Format builtins
                "to_string_i32" | "to_string_f64" |
                // HashMap builtins (default str->f64)
                "map_new" | "map_insert" | "map_get" | "map_contains" | "map_len" | "map_remove" |
                // HashMap builtins (typed i32->i32). Fully wired in codegen
                // (math_builtin_to_c -> build_map_*, return-type table, runtime
                // funcs) but were never registered here, so a call resolved to
                // `undefined variable` before codegen ever ran. See 68_hashmap.
                "map_new_i32" | "map_insert_i32" | "map_get_i32" | "map_contains_i32" | "map_len_i32" | "map_remove_i32" |
                // HashMap builtins (typed i64->f64). Same completion as the i32
                // family: runtime (build_hmap_*_i64_f64), mapping, and return
                // types all exist; only this allow-list entry was missing.
                "map_new_i64" | "map_insert_i64" | "map_get_i64" | "map_contains_i64" | "map_len_i64" | "map_remove_i64" |
                // Vulkan runtime builtins
                "build_vk_init" | "build_vk_load_shader_file" | "build_vk_run_compute" | "build_vk_shutdown" |
                // M5 parallel map and for (checked by types::parallel)
                "par_for" | "par_map"
            ) || super::math_names::is_math_builtin(name);
            if is_builtin {
                // Return a generic function type - the lowerer handles the actual dispatch
                Ty::error() // Silently accept; codegen resolves these
            } else {
                self.error(
                    TypeError::UndefinedVariable {
                        name: ident.name.to_string(),
                    },
                    span,
                );
                Ty::error()
            }
        }
    }

    fn infer_path(&mut self, path: &ast::Path, span: Span) -> Ty {
        // For simple paths, treat as variable lookup
        if path.is_simple() {
            if let Some(ident) = path.last_ident() {
                return self.infer_ident(ident, span);
            }
        }

        // Handle qualified paths (e.g., std::vec::Vec, Type::method)

        // Handle standard library paths (std::iter::repeat, std::mem::replace, etc.)
        let segments: Vec<&str> = path
            .segments
            .iter()
            .map(|s| s.ident.name.as_ref())
            .collect();
        if segments.len() >= 3 && segments[0] == "std" {
            let full_path = segments.join("::");
            match full_path.as_str() {
                "std::iter::repeat" => {
                    // repeat(value) -> impl Iterator<Item=T>
                    return Ty::function(vec![Ty::fresh_var()], Ty::fresh_var());
                }
                "std::mem::replace" => {
                    // replace(&mut T, T) -> T
                    let t = Ty::fresh_var();
                    return Ty::function(
                        vec![
                            Ty::reference(None, Mutability::Mutable, t.clone()),
                            t.clone(),
                        ],
                        t,
                    );
                }
                "std::mem::swap" => {
                    return Ty::function(vec![Ty::fresh_var(), Ty::fresh_var()], Ty::unit());
                }
                "std::mem::size_of"
                | "std::mem::align_of"
                | "core::mem::size_of"
                | "core::mem::align_of"
                | "mem::size_of"
                | "mem::align_of" => {
                    return Ty::function(vec![], Ty::int(IntTy::Usize));
                }
                "std::mem::drop" | "std::mem::forget" => {
                    return Ty::function(vec![Ty::fresh_var()], Ty::unit());
                }
                "std::ptr::null" | "std::ptr::null_mut" => {
                    return Ty::fresh_var();
                }
                "std::ptr::write"
                | "std::ptr::read"
                | "std::ptr::copy"
                | "std::ptr::copy_nonoverlapping" => {
                    return Ty::function(vec![Ty::fresh_var(), Ty::fresh_var()], Ty::unit());
                }
                "std::cmp::min" | "std::cmp::max" => {
                    let t = Ty::fresh_var();
                    return Ty::function(vec![t.clone(), t.clone()], t);
                }
                "std::cmp::Ordering::Less"
                | "std::cmp::Ordering::Equal"
                | "std::cmp::Ordering::Greater" => {
                    return Ty::fresh_var();
                }
                _ => {
                    // Unknown std:: path - return fresh var
                    return Ty::fresh_var();
                }
            }
        }

        if let Some(last) = segments.last() {
            if let Some(ty) = Self::ambient_capability_function_type(last) {
                return ty;
            }
        }

        if let Some(ty) = self.enum_variant_constructor_type(path) {
            return ty;
        }

        // Box::new(T) -> Box<T> (issue #83), Arc::new(T) -> Arc<T>, Rc::new(T) -> Rc<T>.
        // Arc and Rc allocate a refcounted header before the payload in the C runtime.
        if segments.len() == 2
            && matches!(segments[0], "Box" | "Rc" | "Arc")
            && self.ctx.lookup_type_by_name(segments[0]).is_none()
        {
            match segments[1] {
                "new" => {
                    let t = Ty::fresh_var();
                    return Ty::function(vec![t.clone()], Ty::ptr(Mutability::Mutable, t));
                }
                "clone" if matches!(segments[0], "Rc" | "Arc") => {
                    let t = Ty::fresh_var();
                    let ptr_t = Ty::ptr(Mutability::Mutable, t);
                    return Ty::function(
                        vec![Ty::reference(None, Mutability::Immutable, ptr_t.clone())],
                        ptr_t,
                    );
                }
                "strong_count" if matches!(segments[0], "Rc" | "Arc") => {
                    let t = Ty::fresh_var();
                    let ptr_t = Ty::ptr(Mutability::Mutable, t);
                    return Ty::function(
                        vec![Ty::reference(None, Mutability::Immutable, ptr_t)],
                        Ty::int(IntTy::Usize),
                    );
                }
                _ => {}
            }
        }

        // slice::from_raw_parts(p, n): a `&[T]` over `n` elements at `p`, the way a
        // C host hands over an array. Indexing the slice is bounds-checked against
        // `n`; the call itself trusts `p` and `n`, so it needs an `unsafe` context.
        // slice::from_raw_parts_mut(p, n) is the same over a `*mut T`, giving a `&mut [T]`
        // the host's buffer can be written through (an audio callback's output, say).
        let raw_parts_mut =
            segments.len() == 2 && segments[0] == "slice" && segments[1] == "from_raw_parts_mut";
        if segments.len() == 2
            && segments[0] == "slice"
            && (segments[1] == "from_raw_parts" || raw_parts_mut)
        {
            // a call's callee path is typed more than once; report it once
            let reported = self
                .errors
                .iter()
                .any(|e| e.span == span && matches!(e.error, TypeError::UnsafeOutsideUnsafe));
            if self.unsafe_depth == 0 && !reported {
                self.error(TypeError::UnsafeOutsideUnsafe, span);
            }
            let t = Ty::fresh_var();
            let m = if raw_parts_mut {
                Mutability::Mutable
            } else {
                Mutability::Immutable
            };
            return Ty::function(
                vec![Ty::ptr(m, t.clone()), Ty::int(IntTy::Usize)],
                Ty::reference(None, m, Ty::slice(t)),
            );
        }

        // Check for associated function: Type::func (2-segment path)
        if segments.len() == 2 {
            let mut type_name = segments[0];
            let func_name = segments[1];

            // Resolve "Self" to the actual type name in the current impl context
            let resolved_name;
            if type_name == "Self" {
                if let Some(self_ty) = self.ctx.get_self_ty() {
                    if let TyKind::Adt(def_id, _) = &self_ty.kind {
                        if let Some(td) = self.ctx.lookup_type(*def_id) {
                            resolved_name = td.name.to_string();
                            type_name = &resolved_name;
                        }
                    }
                }
            }

            // Handle well-known type constants (f64::INFINITY, f32::NAN, etc.)
            match (type_name, func_name) {
                (
                    "f64",
                    "INFINITY" | "NEG_INFINITY" | "NAN" | "MIN" | "MAX" | "MIN_POSITIVE"
                    | "EPSILON",
                ) => {
                    return Ty::float(FloatTy::F64);
                }
                (
                    "f32",
                    "INFINITY" | "NEG_INFINITY" | "NAN" | "MIN" | "MAX" | "MIN_POSITIVE"
                    | "EPSILON",
                ) => {
                    return Ty::float(FloatTy::F32);
                }
                ("f64", "from_bits") => {
                    return Ty::function(vec![Ty::int(IntTy::U64)], Ty::float(FloatTy::F64));
                }
                ("f32", "from_bits") => {
                    return Ty::function(vec![Ty::int(IntTy::U32)], Ty::float(FloatTy::F32));
                }
                ("i32", "MIN" | "MAX") => return Ty::int(IntTy::I32),
                ("i64", "MIN" | "MAX") => return Ty::int(IntTy::I64),
                ("u32", "MIN" | "MAX") => return Ty::int(IntTy::U32),
                ("u64", "MIN" | "MAX") => return Ty::int(IntTy::U64),
                ("usize", "MIN" | "MAX") => return Ty::int(IntTy::Usize),
                ("isize", "MIN" | "MAX") => return Ty::int(IntTy::Isize),
                ("String", "new") => return Ty::function(vec![], Ty::str()),
                ("String", "with_capacity") => {
                    return Ty::function(vec![Ty::int(IntTy::Usize)], Ty::str());
                }
                _ => {}
            }

            // Look up as an inherent method/associated function (by type name → DefId)
            if let Some(method) = self
                .ctx
                .lookup_inherent_method_by_name(type_name, func_name)
            {
                // Freshen generic params so the unifier can solve them from context.
                // e.g., SimpleMap::new() returns SimpleMap<K,V> → SimpleMap<?0,?1>
                let param_tys: Vec<Ty> = method
                    .sig
                    .params
                    .iter()
                    .map(|(_, ty)| ty.freshen_params())
                    .collect();
                return Ty::function_with_effects(
                    param_tys,
                    method.sig.ret.freshen_params(),
                    method.sig.effects.clone(),
                );
            }

            // Look up as an associated constant (`Vec3::ONE`, `Mat4::IDENTITY`).
            if let Some(const_ty) = self
                .ctx
                .lookup_assoc_const_by_name(type_name, func_name)
                .cloned()
            {
                return const_ty;
            }

            // For module-qualified paths (e.g., convert::xyz_to_lab), the first
            // segment is a module name, not a type.  Looking up just the bare
            // function name via `lookup_var_scheme` can resolve to a DIFFERENT
            // overload (e.g., a local 1-param `xyz_to_lab` shadows the module's
            // 2-param version).  Only fall back to bare-name lookup when the
            // first segment is a known type (Type::method pattern).
            let first_is_type = self.ctx.lookup_type_by_name(type_name).is_some()
                || self
                    .ctx
                    .lookup_inherent_method_by_name(type_name, "new")
                    .is_some();
            if first_is_type {
                if let Some(scheme) = self.ctx.lookup_var_scheme(func_name) {
                    return scheme.instantiate();
                }
            } else if let Some(ty) = self.ctx.lookup_module_binding(type_name, func_name) {
                return ty.freshen_params();
            } else {
                // Module-qualified call: return a fresh type variable so that
                // type inference resolves it from the call-site arguments
                // rather than accidentally picking a wrong local overload.
                return Ty::fresh_var();
            }
        }

        // Try to resolve the last segment as a type or function
        if let Some(last) = path.last_ident() {
            let name = last.name.as_ref();

            // Check if it's a type in the context
            if let Some(type_def) = self.ctx.lookup_type_by_name(name) {
                let def_id = type_def.def_id;
                // Return the type with fresh type parameters if generic
                let substs: Vec<Ty> = type_def.generics.iter().map(|_| Ty::fresh_var()).collect();
                return Ty::adt(def_id, substs);
            }

            // Check if it's a static/const function
            if let Some(scheme) = self.ctx.lookup_var_scheme(name) {
                return scheme.instantiate();
            }
        }

        // Fallback: return fresh variable (will be constrained by usage)
        Ty::fresh_var()
    }

    // =========================================================================
    // COMPOUND EXPRESSION INFERENCE
    // =========================================================================

    fn infer_tuple(&mut self, elems: &[ast::Expr]) -> Ty {
        let elem_tys: Vec<_> = elems.iter().map(|e| self.infer_expr(e)).collect();
        for (elem, ty) in elems.iter().zip(elem_tys.iter()) {
            self.reject_linear_escape(ty, elem.span, "a tuple");
        }
        Ty::tuple(elem_tys)
    }

    fn infer_array(&mut self, elems: &[ast::Expr], span: Span) -> Ty {
        if elems.is_empty() {
            // Empty array - need element type from context
            let elem_ty = Ty::fresh_var();
            return Ty::array(elem_ty, 0);
        }

        let first_ty = self.infer_expr(&elems[0]);
        self.reject_linear_escape(&first_ty, elems[0].span, "an array");
        for elem in &elems[1..] {
            let elem_ty = self.infer_expr(elem);
            let _ = self.unify(&first_ty, &elem_ty, span);
            self.reject_linear_escape(&elem_ty, elem.span, "an array");
        }

        Ty::array(self.apply(&first_ty), elems.len())
    }

    fn infer_array_repeat(&mut self, element: &ast::Expr, count: &ast::Expr, span: Span) -> Ty {
        let elem_ty = self.infer_expr(element);
        // An array-repeat `[x; n]` duplicates `x` into n slots: a literal clone.
        self.reject_linear_escape(&elem_ty, element.span, "a repeated array");

        // Evaluate count as const expression
        let size = self.eval_const_expr(count).unwrap_or_else(|| {
            // If we can't evaluate it, check that the count has an integer type
            let count_ty = self.infer_expr(count);
            let _ = self.unify(&count_ty, &Ty::int(IntTy::Usize), span);
            0 // Placeholder for unknown const
        });

        Ty::array(elem_ty, size)
    }

    // =========================================================================
    // OPERATOR INFERENCE
    // =========================================================================

    fn infer_unary(&mut self, op: UnaryOp, expr: &ast::Expr, span: Span) -> Ty {
        // `&x` / `&mut x` borrow their operand: it must not consume a linear value.
        let is_borrow = matches!(op, UnaryOp::Ref | UnaryOp::RefMut);
        if is_borrow {
            self.borrow_depth += 1;
        }
        self.negated_literal = op == UnaryOp::Neg && Self::int_literal_of(expr).is_some();
        let inner_ty = self.infer_expr(expr);
        self.negated_literal = false;
        if is_borrow {
            self.borrow_depth = self.borrow_depth.saturating_sub(1);
        }

        match op {
            UnaryOp::Neg => {
                // Negation works on numeric types
                let result = self.apply(&inner_ty);
                // `-v` on a type with `impl Neg` has the type `neg` returns.
                if let TyKind::Adt(def_id, _) = &result.kind {
                    let found = self.ctx.lookup_operator_method(*def_id, "neg").cloned();
                    if let Some((None, ret)) = found {
                        return self.apply(&ret);
                    }
                }
                self.check_const_integer_expr(
                    &ast::Expr::new(
                        ExprKind::Unary {
                            op,
                            expr: Box::new(expr.clone()),
                        },
                        span,
                    ),
                    &result,
                    span,
                );
                result
            }
            UnaryOp::Not => {
                // Logical not on bool, bitwise not on integers
                inner_ty
            }
            UnaryOp::BitNot => {
                // Bitwise not on integers
                inner_ty
            }
            UnaryOp::Deref => {
                // Dereference: *ref → T (strip one reference layer)
                let resolved = self.apply(&inner_ty);
                let result = match &resolved.kind {
                    TyKind::Ref(_, _, pointee) => (**pointee).clone(),
                    TyKind::Ptr(_, pointee) => (**pointee).clone(),
                    // If the type is an unresolved variable, return a fresh var
                    // that will be constrained later through unification
                    TyKind::Var(_) | TyKind::Infer(_) => Ty::fresh_var(),
                    // Dereferencing a non-reference type is an error
                    _ => {
                        self.error(
                            TypeError::NotDereferenceable {
                                ty: resolved.clone(),
                            },
                            expr.span,
                        );
                        Ty::error()
                    }
                };
                // No-cloning: moving a linear value out of a reference clones it.
                if self.borrow_depth == 0 {
                    self.reject_linear_escape(
                        &result,
                        expr.span,
                        "a value moved out of a reference",
                    );
                }
                result
            }
            UnaryOp::Ref => {
                // Reference: &expr → &T where T = typeof(expr)
                // Track the borrow if the inner expression is a variable
                if let ExprKind::Ident(ident) = &expr.kind {
                    let var_name = ident.name.as_ref();
                    // Cannot take shared reference while mutably borrowed
                    if self.borrow_state.has_mut_borrow(var_name) {
                        self.error(
                            TypeError::AlreadyBorrowed {
                                variable: var_name.to_string(),
                            },
                            expr.span,
                        );
                    }
                    self.borrow_state
                        .add_borrow(Arc::from(var_name), None, false);
                }
                Ty::reference(None, Mutability::Immutable, inner_ty)
            }
            UnaryOp::RefMut => {
                // Mutable reference: &mut expr → &mut T
                if let ExprKind::Ident(ident) = &expr.kind {
                    let var_name = ident.name.as_ref();
                    // Cannot take mutable reference while any borrow is active
                    if self.borrow_state.has_any_borrow(var_name) {
                        self.error(
                            TypeError::DoubleMutableBorrow {
                                variable: var_name.to_string(),
                            },
                            expr.span,
                        );
                    }
                    self.borrow_state
                        .add_borrow(Arc::from(var_name), None, true);
                }
                Ty::reference(None, Mutability::Mutable, inner_ty)
            }
        }
    }

    /// Pre-check for `+`/`-`: when both applied operands are `TyKind::Float`
    /// with `Some` unit dimensions, run the shipped `checked_add`/
    /// `checked_sub` algebra and, on mismatch, produce the operation-worded
    /// `UnitOperationMismatch`. Returns `None` whenever the pre-check does
    /// not apply (not both concrete floats, dimensions agree, or either
    /// side is unconstrained `None`); the unifier's Float-arm unit rule
    /// remains the enforcement backstop for every shape this misses (type
    /// variables, mixed annotation, argument passing).
    fn unit_binop_precheck(&self, left_ty: &Ty, right_ty: &Ty, is_add: bool) -> Option<TypeError> {
        let left_applied = self.apply(left_ty);
        let right_applied = self.apply(right_ty);
        if let (TyKind::Float(_), TyKind::Float(_)) = (&left_applied.kind, &right_applied.kind) {
            if let (Some(a), Some(b)) = (left_applied.unit_dim, right_applied.unit_dim) {
                let result = if is_add {
                    a.checked_add(&b)
                } else {
                    a.checked_sub(&b)
                };
                if let Err(units::UnitError::Mismatch {
                    left,
                    right,
                    operation,
                }) = result
                {
                    return Some(TypeError::UnitOperationMismatch {
                        operation,
                        left: left.to_canonical_string(),
                        right: right.to_canonical_string(),
                    });
                }
            }
        }
        None
    }

    /// The unit of a float type (through one reference), or `None` for an
    /// unannotated float or any other type.
    fn float_unit_dim(&self, ty: &Ty) -> Option<units::Dimension> {
        let applied = self.apply(ty);
        match &applied.kind {
            TyKind::Float(_) => applied.unit_dim,
            TyKind::Ref(_, _, inner) if matches!(inner.kind, TyKind::Float(_)) => inner.unit_dim,
            _ => None,
        }
    }

    /// Checks a call to a free maths builtin (`sqrt`, `sin`, `pow`, `clamp`,
    /// ...). These resolve to no signature, so before this check `sin(true)`
    /// and `pow(2.0)` passed and then failed in the C compiler. Checked here:
    /// the argument count, that no argument is a bool, string, char, unit or
    /// function, and the unit rule of the method form (`sqrt(area)` is
    /// `area.sqrt()`, `sin(d)` needs a dimensionless `d`). Returns `None` when
    /// the call is not a maths builtin or nothing decides its type, so the
    /// caller keeps its old result.
    fn free_math_builtin_type(
        &mut self,
        func: &ast::Expr,
        args: &[ast::Expr],
        arg_tys: &[Ty],
        span: Span,
    ) -> Option<Ty> {
        let ExprKind::Ident(ident) = &func.kind else {
            return None;
        };
        let name = ident.name.as_ref();
        // Vector/shader free math builtins (`normalize`, `cross`, `dot`,
        // `reflect`, `lerp`, `mix`, `smoothstep`): preserve the vector ADT
        // (or scalar float for `dot`) instead of returning an unconstrained
        // fresh type variable that later unifies with `f32`.
        if self.ctx.lookup_var(name).is_none() {
            let is_vec_adt = |ty: &Ty| -> Option<&str> {
                let TyKind::Adt(def_id, _) = &ty.kind else {
                    return None;
                };
                let tname = self.ctx.lookup_type(*def_id)?.name.as_ref();
                matches!(
                    tname,
                    "Vec2" | "Vec3" | "Vec4" | "DVec3" | "vec2" | "vec3" | "vec4"
                )
                .then_some(tname)
            };
            match (name, arg_tys.len()) {
                ("normalize", 1) | ("cross", 2) | ("reflect", 2) => {
                    let first = self.apply(&arg_tys[0]);
                    if is_vec_adt(&first).is_some() || matches!(first.kind, TyKind::Float(_)) {
                        return Some(first);
                    }
                }
                ("dot", 2) | ("distance", 2) | ("length", 1) => {
                    let first = self.apply(&arg_tys[0]);
                    if let Some(vname) = is_vec_adt(&first) {
                        return Some(if vname == "DVec3" {
                            Ty::float(FloatTy::F64)
                        } else {
                            Ty::float(FloatTy::F32)
                        });
                    }
                }
                ("lerp" | "mix", 3) => {
                    let first = self.apply(&arg_tys[0]);
                    if is_vec_adt(&first).is_some() || matches!(first.kind, TyKind::Float(_)) {
                        return Some(first);
                    }
                }
                _ => {}
            }
        }
        let (method, arities): (&str, &[usize]) = match name {
            "pow" => ("powf", &[2]),
            "log" | "ln" => ("ln", &[1]),
            "atan" => ("atan", &[1, 2]),
            "atan2" | "min" | "max" => (name, &[2]),
            "clamp" => (name, &[3]),
            "sqrt" | "sin" | "cos" | "tan" | "abs" | "sinh" | "cosh" | "tanh" | "asin" | "acos"
            | "log2" | "log10" | "exp" | "exp2" | "floor" | "ceil" | "round" | "fract" | "cbrt"
            | "erf" | "erfc" => (name, &[1]),
            _ => return None,
        };
        if self.ctx.lookup_var(name).is_some() {
            return None;
        }
        if !arities.contains(&args.len()) {
            self.error(
                TypeError::ArityMismatch {
                    expected: arities[0],
                    found: args.len(),
                },
                span,
            );
            return Some(Ty::error());
        }
        for (arg, ty) in args.iter().zip(arg_tys) {
            let applied = self.apply(ty);
            let wrong = match &applied.kind {
                TyKind::Bool | TyKind::Str | TyKind::Char | TyKind::Fn(_) => true,
                TyKind::Tuple(elems) => elems.is_empty(),
                _ => false,
            };
            if wrong {
                self.error(
                    TypeError::TypeMismatch {
                        expected: Ty::float(FloatTy::F64),
                        found: applied,
                    },
                    arg.span,
                );
                return Some(Ty::error());
            }
        }
        let dims: Vec<_> = arg_tys.iter().map(|t| self.float_unit_dim(t)).collect();
        // atan with two arguments is atan2 (GLSL's `atan(y, x)`).
        let method = if name == "atan" && args.len() == 2 {
            "atan2"
        } else {
            method
        };
        let exponent = args
            .get(1)
            .and_then(super::unit_methods::literal_integer_exponent);
        let Some(unit_result) =
            super::unit_methods::float_method(method, dims[0], &dims[1..], exponent)
        else {
            // No unit decides the type. A float argument still does: `floor(x)` on
            // an `f64` is an `f64`, never a fresh variable that an `i32` return
            // could absorb (issue #178: the C then truncated with no check).
            let first = self.apply(&arg_tys[0]);
            return match first.kind {
                TyKind::Float(_) => Some(first),
                _ => None,
            };
        };
        match unit_result {
            Ok(dim) => {
                let first = self.apply(&arg_tys[0]);
                let mut out = match (&first.kind, method) {
                    (TyKind::Float(_), _) => first,
                    _ => Ty::float(FloatTy::F64),
                };
                out.unit_dim = dim;
                Some(out)
            }
            Err(e) => {
                let e = match e {
                    TypeError::UnitNotDimensionless { found, .. } => {
                        TypeError::UnitNotDimensionless {
                            operation: format!("{name}()"),
                            found,
                        }
                    }
                    other => other,
                };
                self.error(e, span);
                Some(Ty::error())
            }
        }
    }

    /// The same pre-check as [`Self::unit_binop_precheck`], for comparison
    /// operators (`checked_compare`).
    fn unit_compare_precheck(&self, left_ty: &Ty, right_ty: &Ty) -> Option<TypeError> {
        let left_applied = self.apply(left_ty);
        let right_applied = self.apply(right_ty);
        if let (TyKind::Float(_), TyKind::Float(_)) = (&left_applied.kind, &right_applied.kind) {
            if let (Some(a), Some(b)) = (left_applied.unit_dim, right_applied.unit_dim) {
                if let Err(units::UnitError::Mismatch {
                    left,
                    right,
                    operation,
                }) = a.checked_compare(&b)
                {
                    return Some(TypeError::UnitOperationMismatch {
                        operation,
                        left: left.to_canonical_string(),
                        right: right.to_canonical_string(),
                    });
                }
            }
        }
        None
    }

    fn infer_binary(&mut self, op: BinOp, left: &ast::Expr, right: &ast::Expr, span: Span) -> Ty {
        let left_ty = self.infer_expr(left);
        let right_ty = self.infer_expr(right);

        if op != BinOp::Pipe {
            let left_applied = self.apply(&left_ty);
            let right_applied = self.apply(&right_ty);
            if matches!(left_applied.kind, TyKind::Fn(_))
                || matches!(right_applied.kind, TyKind::Fn(_))
            {
                self.error(
                    TypeError::InvalidBinaryOp {
                        op: op.as_str().to_string(),
                        left: left_applied,
                        right: right_applied,
                    },
                    span,
                );
                return Ty::error();
            }
        }

        // An operator a user type or primitive implements: pick the overload
        // matching the right operand (preserving multiple overloads like
        // `Vec3 * f32`, `Vec3 * Vec3`, `f32 * Vec3`, `Mat4 * Vec4`, `Mat4 * Mat4`).
        let operator_method = match op {
            BinOp::Add => Some("add"),
            BinOp::Sub => Some("sub"),
            BinOp::Mul => Some("mul"),
            BinOp::Div => Some("div"),
            BinOp::Rem => Some("rem"),
            _ => None,
        };
        if let Some(method) = operator_method {
            let left_applied = self.apply(&left_ty);
            let right_applied = self.apply(&right_ty);
            let rhs_matches = |rhs: &Ty, actual: &Ty| -> bool {
                let rhs_inner = match &rhs.kind {
                    TyKind::Ref(_, _, i) => i.as_ref(),
                    _ => rhs,
                };
                let act_inner = match &actual.kind {
                    TyKind::Ref(_, _, i) => i.as_ref(),
                    _ => actual,
                };
                match (&rhs_inner.kind, &act_inner.kind) {
                    (TyKind::Adt(d1, _), TyKind::Adt(d2, _)) => d1 == d2,
                    (TyKind::Float(_), TyKind::Float(_))
                    | (
                        TyKind::Float(_),
                        TyKind::Infer(InferTy {
                            kind: InferKind::Float,
                            ..
                        }),
                    )
                    | (TyKind::Int(_), TyKind::Int(_))
                    | (
                        TyKind::Int(_),
                        TyKind::Infer(InferTy {
                            kind: InferKind::Int,
                            ..
                        }),
                    )
                    | (TyKind::Bool, TyKind::Bool) => true,
                    _ => false,
                }
            };
            // Resolve float-literal LHS against `impl Op<Adt> for f32/f64` (e.g. `2.0 * v`).
            let candidate_targets: Vec<(super::context::OperatorTarget, Option<Ty>)> =
                if let Some(target) = super::context::OperatorTarget::from_ty(&left_applied) {
                    vec![(target, None)]
                } else if matches!(
                    left_applied.kind,
                    TyKind::Infer(InferTy {
                        kind: InferKind::Float,
                        ..
                    })
                ) {
                    vec![
                        (
                            super::context::OperatorTarget::Float(FloatTy::F32),
                            Some(Ty::float(FloatTy::F32)),
                        ),
                        (
                            super::context::OperatorTarget::Float(FloatTy::F64),
                            Some(Ty::float(FloatTy::F64)),
                        ),
                    ]
                } else {
                    Vec::new()
                };
            for (target, concrete_lhs) in candidate_targets {
                let overloads: Vec<(Option<Ty>, Ty)> =
                    self.ctx.lookup_operator_methods(target, method).to_vec();
                if overloads.is_empty() {
                    continue;
                }
                let is_primitive_lhs = matches!(
                    target,
                    super::context::OperatorTarget::Int(_)
                        | super::context::OperatorTarget::Float(_)
                        | super::context::OperatorTarget::Bool
                );
                let matched = overloads
                    .iter()
                    .find(|(rhs, _)| rhs.as_ref().is_some_and(|r| rhs_matches(r, &right_applied)))
                    .or_else(|| {
                        if !is_primitive_lhs && overloads.len() == 1 {
                            overloads.first()
                        } else {
                            None
                        }
                    });
                if let Some((Some(rhs), ret)) = matched {
                    if let Some(lhs_ty) = concrete_lhs {
                        let _ = self.unify(&left_ty, &lhs_ty, span);
                    }
                    let _ = self.unify(rhs, &right_ty, span);
                    return self.apply(ret);
                }
            }
        }

        match op {
            // Broadcasting operators (I4): elementwise over fixed-size `Array<T,N>`.
            // Both arrays must share an element type and length; scalar broadcast
            // unifies the scalar with the array element type. Length mismatch is a
            // compile-time error. Handled BEFORE the scalar arithmetic arm so scalar
            // broadcast (`arr .* 2.0`) is not rejected by the left==right unify.
            BinOp::DotAdd | BinOp::DotSub | BinOp::DotMul | BinOp::DotDiv => {
                let left_applied = self.apply(&left_ty);
                let right_applied = self.apply(&right_ty);
                match (&left_applied.kind, &right_applied.kind) {
                    (TyKind::Array(l_elem, l_len), TyKind::Array(r_elem, r_len)) => {
                        if l_len != r_len {
                            self.error(
                                TypeError::ArrayLengthMismatch {
                                    expected: *l_len,
                                    found: *r_len,
                                },
                                span,
                            );
                            return Ty::error();
                        }
                        // Reject zero-length broadcast: there is no element to
                        // operate on, and lowering it would dead-end inference or
                        // emit an empty `double w[0]` declaration.
                        if *l_len == 0 {
                            self.error(
                                TypeError::InvalidBinaryOp {
                                    op: op.as_str().to_string(),
                                    left: left_applied.clone(),
                                    right: right_applied.clone(),
                                },
                                span,
                            );
                            return Ty::error();
                        }
                        let _ = self.unify(l_elem, r_elem, span);
                        let elem_applied = self.apply(l_elem);
                        if !is_broadcastable_elem(&elem_applied.kind) {
                            self.error(
                                TypeError::InvalidBinaryOp {
                                    op: op.as_str().to_string(),
                                    left: left_applied.clone(),
                                    right: right_applied.clone(),
                                },
                                span,
                            );
                            return Ty::error();
                        }
                        Ty::array(elem_applied, *l_len)
                    }
                    (TyKind::Array(elem, len), _) => {
                        // array `.` scalar: broadcast the scalar over each element.
                        let len = *len;
                        let _ = self.unify(elem, &right_applied, span);
                        let elem_applied = self.apply(elem);
                        if !is_broadcastable_elem(&elem_applied.kind) {
                            self.error(
                                TypeError::InvalidBinaryOp {
                                    op: op.as_str().to_string(),
                                    left: left_applied.clone(),
                                    right: right_applied.clone(),
                                },
                                span,
                            );
                            return Ty::error();
                        }
                        Ty::array(elem_applied, len)
                    }
                    (_, TyKind::Array(elem, len)) => {
                        // scalar `.` array: broadcast the scalar over each element.
                        let len = *len;
                        let _ = self.unify(&left_applied, elem, span);
                        let elem_applied = self.apply(elem);
                        if !is_broadcastable_elem(&elem_applied.kind) {
                            self.error(
                                TypeError::InvalidBinaryOp {
                                    op: op.as_str().to_string(),
                                    left: left_applied.clone(),
                                    right: right_applied.clone(),
                                },
                                span,
                            );
                            return Ty::error();
                        }
                        Ty::array(elem_applied, len)
                    }
                    _ => {
                        self.error(
                            TypeError::InvalidBinaryOp {
                                op: op.as_str().to_string(),
                                left: left_applied,
                                right: right_applied,
                            },
                            span,
                        );
                        Ty::error()
                    }
                }
            }

            // Add, Subtract: a pre-check reports the operation-worded
            // `UnitOperationMismatch` when both operands are unit-carrying
            // floats with different dimensions; the unify below remains the
            // enforcement backstop for every other shape (vars, mixed
            // annotation, argument passing). Same-dimension math (`m % m`)
            // and every non-unit case fall through to the unchanged body.
            BinOp::Add | BinOp::Sub => {
                if let Some(err) = self.unit_binop_precheck(&left_ty, &right_ty, op == BinOp::Add) {
                    self.error(err, span);
                    return Ty::error();
                }
                let _ = self.unify(&left_ty, &right_ty, span);
                let result = self.apply(&left_ty);
                self.check_const_integer_expr(
                    &ast::Expr::new(
                        ExprKind::Binary {
                            op,
                            left: Box::new(left.clone()),
                            right: Box::new(right.clone()),
                        },
                        span,
                    ),
                    &result,
                    span,
                );
                result
            }

            // Remainder: no operation-worded pre-check (per design, `m % m`
            // is correct Rem semantics and comes free from the unifier's
            // Float-arm unit rule alone).
            BinOp::Rem => {
                let _ = self.unify(&left_ty, &right_ty, span);
                self.apply(&left_ty)
            }

            // Multiply, Divide: derived dimensions. When at least one
            // operand is a unit-carrying float, unify STRIPPED copies (unit
            // dimension removed) so float-width coercion still happens
            // without a spurious dimension mismatch, then attach the
            // computed product/quotient dimension to the result. A `None`
            // operand counts as dimensionless in the computation (so
            // `2.0 * d` keeps `d`'s unit), but `None * None` stays `None`:
            // never invent a unit neither operand wrote.
            BinOp::Mul | BinOp::Div => {
                let left_applied = self.apply(&left_ty);
                let right_applied = self.apply(&right_ty);
                let both_float_dims = match (&left_applied.kind, &right_applied.kind) {
                    (TyKind::Float(_), TyKind::Float(_)) => {
                        Some((left_applied.unit_dim, right_applied.unit_dim))
                    }
                    _ => None,
                };
                match both_float_dims {
                    Some((l, r)) if l.is_some() || r.is_some() => {
                        let mut left_stripped = left_applied.clone();
                        left_stripped.unit_dim = None;
                        let mut right_stripped = right_applied.clone();
                        right_stripped.unit_dim = None;
                        let _ = self.unify(&left_stripped, &right_stripped, span);
                        let mut result = self.apply(&left_stripped);
                        let l_dim = l.unwrap_or(units::Dimension::DIMENSIONLESS);
                        let r_dim = r.unwrap_or(units::Dimension::DIMENSIONLESS);
                        result.unit_dim = Some(if op == BinOp::Mul {
                            l_dim.multiply(&r_dim)
                        } else {
                            l_dim.divide(&r_dim)
                        });
                        result
                    }
                    _ => {
                        let _ = self.unify(&left_ty, &right_ty, span);
                        let result = self.apply(&left_ty);
                        if op == BinOp::Mul {
                            self.check_const_integer_expr(
                                &ast::Expr::new(
                                    ExprKind::Binary {
                                        op,
                                        left: Box::new(left.clone()),
                                        right: Box::new(right.clone()),
                                    },
                                    span,
                                ),
                                &result,
                                span,
                            );
                        }
                        result
                    }
                }
            }

            // Comparison operators: the same operation-worded pre-check as
            // Add/Sub, reported as `compare`; the unifier remains the
            // backstop for every shape the pre-check does not see.
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                if let Some(err) = self.unit_compare_precheck(&left_ty, &right_ty) {
                    self.error(err, span);
                    return Ty::error();
                }
                let _ = self.unify(&left_ty, &right_ty, span);
                Ty::bool()
            }

            // Logical operators
            BinOp::And | BinOp::Or => {
                let _ = self.unify(&left_ty, &Ty::bool(), span);
                let _ = self.unify(&right_ty, &Ty::bool(), span);
                Ty::bool()
            }

            // Bitwise operators
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                let _ = self.unify(&left_ty, &right_ty, span);
                self.apply(&left_ty)
            }

            // Pipe operator (function application)
            BinOp::Pipe => {
                // x |> f is equivalent to f(x)
                let right_ty = self.apply(&right_ty);
                match &right_ty.kind {
                    TyKind::Fn(fn_ty) => {
                        let fn_ty = fn_ty.clone();
                        if fn_ty.params.len() != 1 {
                            self.error(
                                TypeError::ArityMismatch {
                                    expected: fn_ty.params.len(),
                                    found: 1,
                                },
                                span,
                            );
                        }

                        if let Some(param) = fn_ty.params.first() {
                            let left_sources = self.call_sources(left);
                            let _ = self.unify(param, &left_ty, span);
                            self.record_effectful_argument_sources(
                                param,
                                &left_sources,
                                &fn_ty.effects,
                            );
                        }

                        let call_sources = self.call_sources(right);
                        self.record_effectful_callee_sources(&call_sources, &fn_ty.effects);
                        self.apply(&fn_ty.ret)
                    }
                    _ => {
                        let ret_ty = Ty::fresh_var();
                        let expected_fn = Ty::function(vec![left_ty.clone()], ret_ty.clone());
                        let _ = self.unify(&right_ty, &expected_fn, span);
                        self.apply(&ret_ty)
                    }
                }
            }

            // Power operator. A unit-carrying base raised to an integer
            // literal scales the unit's exponents (`d ** 2` on metres is
            // `m^2`); any other exponent on a unit-carrying base is refused,
            // because the result's unit would depend on a runtime value. The
            // exponent itself must be dimensionless.
            BinOp::Pow => {
                let left_dim = match &self.apply(&left_ty).kind {
                    TyKind::Float(_) => self.float_unit_dim(&left_ty),
                    _ => None,
                };
                let right_dim = match &self.apply(&right_ty).kind {
                    TyKind::Float(_) => self.float_unit_dim(&right_ty),
                    _ => None,
                };
                if left_dim.is_none() && right_dim.is_none() {
                    let _ = self.unify(&left_ty, &right_ty, span);
                    return self.apply(&left_ty);
                }
                if let Some(d) = right_dim.filter(|d| !d.is_dimensionless()) {
                    self.error(
                        TypeError::UnitNotDimensionless {
                            operation: "the exponent of `**`".to_string(),
                            found: d.to_canonical_string(),
                        },
                        span,
                    );
                    return Ty::error();
                }
                let mut left_stripped = self.apply(&left_ty);
                left_stripped.unit_dim = None;
                let mut right_stripped = self.apply(&right_ty);
                right_stripped.unit_dim = None;
                let _ = self.unify(&left_stripped, &right_stripped, span);
                let mut result = self.apply(&left_stripped);
                match left_dim {
                    Some(base) => {
                        let exponent = super::unit_methods::literal_integer_exponent(right);
                        match super::unit_methods::power(base, exponent, "`**`") {
                            Ok(dim) => result.unit_dim = dim,
                            Err(e) => {
                                self.error(e, span);
                                return Ty::error();
                            }
                        }
                    }
                    None => result.unit_dim = None,
                }
                result
            }

            // Range operators
            BinOp::Range | BinOp::RangeInclusive => {
                let _ = self.unify(&left_ty, &right_ty, span);
                let elem_ty = self.apply(&left_ty);
                // Returns a Range<T> or RangeInclusive<T> type
                self.make_range_type(elem_ty, op == BinOp::RangeInclusive)
            }

            // Compose operator
            BinOp::Compose => {
                // f >> g => g(f(x))
                Ty::fresh_var()
            }
        }
    }

    fn infer_assign(
        &mut self,
        op: AssignOp,
        target: &ast::Expr,
        value: &ast::Expr,
        span: Span,
    ) -> Ty {
        let target_ty = self.infer_expr(target);
        let value_sources = self.call_sources(value);
        let value_ty = self.infer_expr(value);
        let compound_op_method = match op {
            AssignOp::AddAssign => Some("add"),
            AssignOp::SubAssign => Some("sub"),
            AssignOp::MulAssign => Some("mul"),
            AssignOp::DivAssign => Some("div"),
            AssignOp::RemAssign => Some("rem"),
            _ => None,
        };
        let mut matched_compound_op = false;
        if let Some(method) = compound_op_method {
            let target_applied = self.apply(&target_ty);
            let value_applied = self.apply(&value_ty);
            if let Some(target_key) = super::context::OperatorTarget::from_ty(&target_applied) {
                let overloads: Vec<(Option<Ty>, Ty)> = self
                    .ctx
                    .lookup_operator_methods(target_key, method)
                    .to_vec();
                if let Some((Some(rhs), _)) = overloads.iter().find(|(rhs, _)| {
                    rhs.as_ref().is_some_and(|r| {
                        let ri = match &r.kind {
                            TyKind::Ref(_, _, i) => i.as_ref(),
                            _ => r,
                        };
                        let vi = match &value_applied.kind {
                            TyKind::Ref(_, _, i) => i.as_ref(),
                            _ => &value_applied,
                        };
                        match (&ri.kind, &vi.kind) {
                            (TyKind::Adt(d1, _), TyKind::Adt(d2, _)) => d1 == d2,
                            (TyKind::Float(_), TyKind::Float(_))
                            | (
                                TyKind::Float(_),
                                TyKind::Infer(InferTy {
                                    kind: InferKind::Float,
                                    ..
                                }),
                            )
                            | (TyKind::Int(_), TyKind::Int(_))
                            | (
                                TyKind::Int(_),
                                TyKind::Infer(InferTy {
                                    kind: InferKind::Int,
                                    ..
                                }),
                            ) => true,
                            _ => false,
                        }
                    })
                }) {
                    let _ = self.unify(rhs, &value_ty, span);
                    matched_compound_op = true;
                }
            }
        }
        if !matched_compound_op {
            let _ = self.unify(&target_ty, &value_ty, span);
        }
        self.check_write_through_shared_ref(target, span);
        if let ExprKind::Ident(ident) = &target.kind {
            if self.ctx.var_is_immutable(ident.name.as_ref()) {
                self.error(
                    TypeError::ImmutableAssignment {
                        name: ident.name.to_string(),
                    },
                    span,
                );
            }
        }

        // Borrow check: if assigning a reference to a named variable,
        // track the borrow (same as check_borrow_at_binding for let).
        if let ExprKind::Ident(ident) = &target.kind {
            self.check_borrow_at_binding(ident.name.as_ref(), value, &value_ty, span);
        }

        if op == AssignOp::Assign {
            self.bind_assigned_call_sources(target, value, value_sources, &target_ty);
        }

        Ty::unit()
    }

    /// `xs[i] = v` where `xs` is a shared reference to a slice or an array
    /// (`&[T]`, `&[T; N]`, for example from `slice::from_raw_parts`) writes
    /// through memory the reference does not own for writing: refuse it, the
    /// way a `*const T` is refused by `slice::from_raw_parts_mut`.
    fn check_write_through_shared_ref(&mut self, target: &ast::Expr, span: Span) {
        let ExprKind::Index { expr: base, .. } = &target.kind else {
            return;
        };
        let ExprKind::Ident(ident) = &base.kind else {
            return;
        };
        let Some(ty) = self.ctx.lookup_var(ident.name.as_ref()) else {
            return;
        };
        let ty = self.apply(&ty);
        if let TyKind::Ref(_, Mutability::Immutable, inner) = &ty.kind {
            let inner = self.apply(inner);
            if matches!(inner.kind, TyKind::Slice(_) | TyKind::Array(..)) {
                self.error(
                    TypeError::WriteThroughReadOnly {
                        name: ident.name.to_string(),
                    },
                    span,
                );
            }
        }
    }

    // =========================================================================
    // ACCESS INFERENCE
    // =========================================================================

    fn infer_field(&mut self, expr: &ast::Expr, field: &ast::Ident, span: Span) -> Ty {
        let expr_ty = self.infer_expr(expr);
        let expr_ty = self.apply(&expr_ty);

        match &expr_ty.kind {
            TyKind::Adt(def_id, substs) => {
                // Look up field type in struct definition
                if let Some(type_def) = self.ctx.lookup_type(*def_id) {
                    match &type_def.kind {
                        TypeDefKind::Struct(struct_def) => {
                            let field_name = field.name.as_ref();
                            for (fname, fty) in &struct_def.fields {
                                if fname.as_ref() == field_name {
                                    if matches!(type_def.name.as_ref(), "Vec2" | "Vec3" | "Vec4")
                                        && substs.len() == 1
                                        && matches!(field_name, "x" | "y" | "z" | "w")
                                    {
                                        return substs[0].clone();
                                    }
                                    // Apply generic substitutions to field type
                                    let mut field_ty = fty.clone();
                                    if !substs.is_empty() && !type_def.generics.is_empty() {
                                        let mut _subst = Substitution::new();
                                        for (i, _param) in type_def.generics.iter().enumerate() {
                                            if i < substs.len() {
                                                if let TyKind::Param(_, idx) = &fty.kind {
                                                    if *idx as usize == i {
                                                        field_ty = substs[i].clone();
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    return field_ty;
                                }
                            }
                            if field_name == "m" && type_def.name.as_ref() == "Mat4" {
                                return Ty::array(Ty::array(Ty::float(FloatTy::F32), 4), 4);
                            }
                            if field_name == "m" && type_def.name.as_ref() == "Mat3" {
                                return Ty::array(Ty::array(Ty::float(FloatTy::F32), 3), 3);
                            }
                            // Field not found
                            self.error(
                                TypeError::UndefinedField {
                                    ty: expr_ty,
                                    field: field_name.to_string(),
                                },
                                span,
                            );
                            return Ty::error();
                        }
                        TypeDefKind::Enum(_) => {
                            self.error(
                                TypeError::UndefinedField {
                                    ty: expr_ty,
                                    field: field.name.to_string(),
                                },
                                span,
                            );
                            return Ty::error();
                        }
                    }
                }
                // Type definition not found - return fresh var
                Ty::fresh_var()
            }
            TyKind::Ref(_, _, inner) | TyKind::Ptr(_, inner) => {
                // Auto-deref for field access on references and smart pointers (Box/Arc/Rc)
                let result = self.infer_field_on_type(inner, field, span);
                // No-cloning: a linear value cannot be moved out from behind a
                // reference (`w.coin` where `w: &Wrap` borrows `w`, so the field
                // read does not consume it and could be repeated).
                self.reject_linear_escape(&result, span, "a field read through a reference");
                result
            }
            // Inference variables - allow field access, return fresh var
            TyKind::Var(_) | TyKind::Infer(_) => Ty::fresh_var(),
            // Never type - suppress cascading errors
            TyKind::Never => Ty::never(),
            TyKind::Error => Ty::error(),
            _ => {
                self.error(
                    TypeError::UndefinedField {
                        ty: expr_ty,
                        field: field.name.to_string(),
                    },
                    span,
                );
                Ty::error()
            }
        }
    }

    /// Helper to look up a field on a type (without wrapping in an expression).
    fn infer_field_on_type(&mut self, ty: &Ty, field: &ast::Ident, span: Span) -> Ty {
        let ty = self.apply(ty);
        match &ty.kind {
            TyKind::Adt(def_id, substs) => {
                if let Some(type_def) = self.ctx.lookup_type(*def_id) {
                    if let TypeDefKind::Struct(struct_def) = &type_def.kind {
                        let field_name = field.name.as_ref();
                        for (fname, fty) in &struct_def.fields {
                            if fname.as_ref() == field_name {
                                if matches!(type_def.name.as_ref(), "Vec2" | "Vec3" | "Vec4")
                                    && substs.len() == 1
                                    && matches!(field_name, "x" | "y" | "z" | "w")
                                {
                                    return substs[0].clone();
                                }
                                let mut field_ty = fty.clone();
                                if !substs.is_empty() && !type_def.generics.is_empty() {
                                    for (i, _param) in type_def.generics.iter().enumerate() {
                                        if i < substs.len() {
                                            if let TyKind::Param(_, idx) = &fty.kind {
                                                if *idx as usize == i {
                                                    field_ty = substs[i].clone();
                                                }
                                            }
                                        }
                                    }
                                }
                                return field_ty;
                            }
                        }
                        if field_name == "m" && type_def.name.as_ref() == "Mat4" {
                            return Ty::array(Ty::array(Ty::float(FloatTy::F32), 4), 4);
                        }
                        if field_name == "m" && type_def.name.as_ref() == "Mat3" {
                            return Ty::array(Ty::array(Ty::float(FloatTy::F32), 3), 3);
                        }
                    }
                }
                Ty::fresh_var()
            }
            TyKind::Ref(_, _, inner) | TyKind::Ptr(_, inner) => {
                self.infer_field_on_type(inner, field, span)
            }
            _ => Ty::fresh_var(),
        }
    }

    fn infer_tuple_field(&mut self, expr: &ast::Expr, index: u32, span: Span) -> Ty {
        let expr_ty = self.infer_expr(expr);
        let mut expr_ty = self.apply(&expr_ty);
        // Auto-deref references so `&self.0` on a tuple struct or `&(a, b).0`
        // resolves the same way named struct fields do.
        while let TyKind::Ref(_, _, inner) = &expr_ty.kind {
            expr_ty = self.apply(inner);
        }

        match &expr_ty.kind {
            TyKind::Tuple(elems) => {
                if (index as usize) < elems.len() {
                    elems[index as usize].clone()
                } else {
                    self.error(
                        TypeError::UndefinedField {
                            ty: expr_ty,
                            field: index.to_string(),
                        },
                        span,
                    );
                    Ty::error()
                }
            }
            // Tuple structs and built-in vector types: access fields by numeric index (`val.0`).
            TyKind::Adt(def_id, _substs) => {
                if let Some(type_def) = self.ctx.lookup_type(*def_id) {
                    if let TypeDefKind::Struct(struct_def) = &type_def.kind {
                        if struct_def.is_tuple {
                            let idx_str = index.to_string();
                            for (fname, fty) in &struct_def.fields {
                                if fname.as_ref() == idx_str {
                                    return fty.clone();
                                }
                            }
                        } else if matches!(
                            type_def.name.as_ref(),
                            "vec2" | "vec3" | "vec4" | "uvec3"
                        ) {
                            if let Some((_, fty)) = struct_def.fields.get(index as usize) {
                                return fty.clone();
                            }
                        }
                    }
                }
                self.error(
                    TypeError::UndefinedField {
                        ty: expr_ty,
                        field: index.to_string(),
                    },
                    span,
                );
                Ty::error()
            }
            TyKind::Var(_) | TyKind::Infer(_) => Ty::fresh_var(),
            TyKind::Error => Ty::error(),
            _ => {
                self.error(
                    TypeError::UndefinedField {
                        ty: expr_ty,
                        field: index.to_string(),
                    },
                    span,
                );
                Ty::error()
            }
        }
    }

    fn infer_index(&mut self, expr: &ast::Expr, index: &ast::Expr, span: Span) -> Ty {
        let expr_ty = self.infer_expr(expr);
        let index_ty = self.infer_expr(index);
        let expr_ty = self.apply(&expr_ty);

        // Detect if index is a range expression (a..b, a..=b, ..b, a..)
        let is_range = matches!(&index.kind, ast::ExprKind::Range { .. });

        // Check that index type is usize (or can be unified with usize)
        // Skip for range expressions which have their own type
        if !is_range {
            let resolved_idx = self.apply(&index_ty);
            if !matches!(resolved_idx.kind, TyKind::Int(_)) {
                let _ = self.unify(&index_ty, &Ty::int(IntTy::Usize), span);
            }
        }

        let mut base_ty = expr_ty.clone();
        while let TyKind::Ref(_, _, inner) | TyKind::Ptr(_, inner) = &base_ty.kind {
            base_ty = self.apply(inner);
        }

        match &base_ty.kind {
            TyKind::Array(elem, _) | TyKind::Slice(elem) => {
                if is_range {
                    Ty::slice((**elem).clone())
                } else {
                    (**elem).clone()
                }
            }
            TyKind::Str => {
                if is_range {
                    Ty::str()
                } else {
                    Ty::int(IntTy::I64)
                }
            }
            // ADT types (Vec, HashMap, etc.)
            TyKind::Adt(_, substs) => {
                if !substs.is_empty() {
                    if is_range {
                        // Range indexing on Vec<T> returns [T] (slice)
                        Ty::slice(substs[0].clone())
                    } else {
                        substs[0].clone()
                    }
                } else {
                    Ty::fresh_var()
                }
            }
            // Inference variables - allow indexing, return fresh var
            TyKind::Var(_) | TyKind::Infer(_) => Ty::fresh_var(),
            // Never type - suppress cascading
            TyKind::Never => Ty::never(),
            TyKind::Error => Ty::error(),
            _ => {
                self.error(TypeError::NotIndexable { ty: expr_ty }, span);
                Ty::error()
            }
        }
    }

    // =========================================================================
    // CALL INFERENCE
    // =========================================================================

    /// Extract the simple callee name for multiple-dispatch resolution: a bare
    /// identifier or a single-segment path. Returns `None` for anything else
    /// (field/method/complex expression), which then follows the normal path.
    fn simple_call_name(func: &ast::Expr) -> Option<Arc<str>> {
        match &func.kind {
            ExprKind::Ident(ident) => Some(ident.name.clone()),
            ExprKind::Path(path) if path.segments.len() == 1 => {
                Some(path.segments[0].ident.name.clone())
            }
            _ => None,
        }
    }

    /// Classify how well an argument type matches a parameter type for
    /// dispatch specificity. `None` rules the candidate out at this position.
    /// Exact when the applied types are structurally equal; Coercion when the
    /// argument is coercible via the same subtype/reborrow rules used at call
    /// sites; Generic when the parameter is a type parameter (matches anything).
    ///
    /// DIVERGENCE TRAP: this is a hand-maintained copy of codegen's
    /// `mir_position_match` (`codegen::lower::MirLowerer::mir_position_match`),
    /// over `Ty` instead of `MirType`/`ParamSlot`. Both feed the SAME shared
    /// `resolve_overload`, so the two MUST agree on the per-position ordering
    /// (generic slot -> Generic, exact match -> Exact, numeric literal -> Coercion)
    /// or the checker and codegen will select different overloads (miscompile).
    /// Change one, change the other. One subtlety kept intentionally different:
    /// the `Var`/`Error`-arg -> `Coercion` fallback below exists only on the
    /// checker side (to avoid a spurious NoMatch masking the real per-arg type
    /// error); codegen only runs after the checker has accepted the program.
    fn dispatch_position_match(
        &self,
        param: &Ty,
        arg: &Ty,
    ) -> Option<super::dispatch::PositionMatch> {
        use super::dispatch::PositionMatch;
        let p = self.apply(param);
        let a = self.apply(arg);
        // A generic type parameter matches any argument (least specific). A
        // generic slot appears either as an explicit `Param` or, once a generic
        // signature is lowered, as an unbound type variable (`Var` / general
        // `Infer(Type)`); all of these accept any argument type.
        let is_generic_slot = matches!(
            p.kind,
            TyKind::Param(..)
                | TyKind::Var(_)
                | TyKind::Infer(InferTy {
                    kind: InferKind::Type,
                    ..
                })
        );
        if is_generic_slot {
            return Some(PositionMatch::Generic);
        }
        // Exact structural match is most specific. Compared WITHOUT unit
        // dimensions (`f64<m/s>`, experimental): codegen's mangled overload
        // names come from `MirType` (no unit slot -- units are erased before
        // MIR), so two candidates differing ONLY by unit annotation mangle
        // to the SAME C name. Comparing `unit_dim` here would let the
        // checker uniquely resolve a call that codegen's mangler cannot
        // distinguish, producing C with a duplicate definition -- exactly
        // the DIVERGENCE TRAP this function's doc comment warns about. Both
        // sides stripped keeps the checker and codegen decision procedures
        // in agreement: such an overload set is reported AmbiguousMethod
        // here instead of silently accepted and mis-emitted.
        let mut p_unitless = p.clone();
        p_unitless.unit_dim = None;
        let mut a_unitless = a.clone();
        a_unitless.unit_dim = None;
        if p_unitless == a_unitless {
            return Some(PositionMatch::Exact);
        }
        // Numeric literal defaulting: an unsuffixed integer literal is an
        // `Infer(Int)` variable (defaults to i32) and coerces to any integer
        // parameter but NOT to a float / non-numeric one; symmetrically for
        // float literals. This pins dispatch to buildlang's actual literal
        // behavior (e.g. `add(3,5)` picks the i32 overload, not f64/str).
        match &a.kind {
            TyKind::Infer(it) if it.kind == InferKind::Int => {
                return matches!(p.kind, TyKind::Int(_)).then_some(PositionMatch::Coercion);
            }
            TyKind::Infer(it) if it.kind == InferKind::Float => {
                return matches!(p.kind, TyKind::Float(_)).then_some(PositionMatch::Coercion);
            }
            // A general unconstrained variable or an error arg matches concretely
            // so a single unrelated failure doesn't spuriously report NoMatch;
            // the real type error is reported by the per-arg coercion check.
            TyKind::Error | TyKind::Var(_) | TyKind::Infer(_) => {
                return Some(PositionMatch::Coercion);
            }
            _ => {}
        }
        // Reference parameter matching: ignore lifetime differences, allow
        // `&mut T` -> `&T` reborrow, and match inner types recursively so
        // `&?T` / `&mut Vec<u8>` resolve cleanly against `&HuffmanTree` / `&mut Vec<u8>`.
        if let (TyKind::Ref(_, p_mut, p_inner), TyKind::Ref(_, a_mut, a_inner)) = (&p.kind, &a.kind)
        {
            if *p_mut == *a_mut
                || (*p_mut == Mutability::Immutable && *a_mut == Mutability::Mutable)
            {
                if let Some(inner_match) = self.dispatch_position_match(p_inner, a_inner) {
                    return Some(if *p_mut == *a_mut {
                        inner_match
                    } else {
                        PositionMatch::Coercion
                    });
                }
            }
        }
        // Same-name ADT with compatible type arguments (e.g. `Vec<u8>` vs `Vec<u8>`
        // across different `DefId`s or elided `Vec` args).
        if let (TyKind::Adt(p_def, p_args), TyKind::Adt(a_def, a_args)) = (&p.kind, &a.kind) {
            let same_name = self.ctx.lookup_type(*p_def).map(|t| t.name.as_ref())
                == self.ctx.lookup_type(*a_def).map(|t| t.name.as_ref())
                && self.ctx.lookup_type(*p_def).is_some();
            if same_name || (*p_def == *a_def) {
                if p_args.is_empty() || a_args.is_empty() {
                    return Some(PositionMatch::Coercion);
                }
                if p_args.len() == a_args.len()
                    && p_args
                        .iter()
                        .zip(a_args.iter())
                        .all(|(pa, aa)| self.dispatch_position_match(pa, aa).is_some())
                {
                    return Some(PositionMatch::Exact);
                }
            }
        }
        None
    }

    /// Attempt to resolve an overloaded call by the argument-type tuple.
    ///
    /// Returns `Some(ret_ty)` when `func` names a function with two or more
    /// candidates (the multiple-dispatch path): the args are inferred, the
    /// shared resolver picks the unique most-specific candidate, the args are
    /// checked against the selected signature, and its return type is returned.
    /// Returns `None` for names with zero or one candidate, so the caller falls
    /// through to the existing single-dispatch behavior unchanged.
    fn try_infer_multi_dispatch(
        &mut self,
        func: &ast::Expr,
        args: &[ast::Expr],
        span: Span,
    ) -> Option<Ty> {
        let name = Self::simple_call_name(func)?;
        // Only intercept genuinely overloaded names. Zero or one candidate =>
        // untouched legacy path (byte-identical behavior for non-overloaded
        // names, which is the load-bearing backward-compat guarantee).
        let candidate_count = self.ctx.method_candidates(name.as_ref())?.len();
        if candidate_count < 2 {
            return None;
        }

        // Infer the argument-type tuple once.
        let arg_tys: Vec<Ty> = args.iter().map(|a| self.infer_expr(a)).collect();
        let applied_args: Vec<Ty> = arg_tys.iter().map(|t| self.apply(t)).collect();

        // Snapshot the candidate param/return types (clone out to drop the
        // borrow on `self.ctx` before matching, which borrows `self`).
        let cur_mod = self.ctx.current_mod_path().to_vec();
        let candidates: Vec<(Vec<Ty>, Ty, Vec<Arc<str>>)> = self
            .ctx
            .method_candidates(name.as_ref())
            .map(|cs| {
                cs.iter()
                    .map(|c| {
                        // A generic candidate's type parameters are instantiated
                        // afresh for this call, jointly over params and return.
                        let f = Ty::function(c.param_tys.clone(), c.ret.clone()).freshen_params();
                        match f.kind {
                            TyKind::Fn(fn_ty) => (fn_ty.params, *fn_ty.ret, c.module_path.clone()),
                            _ => (c.param_tys.clone(), c.ret.clone(), c.module_path.clone()),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Adapter so the shared resolver sees each candidate's arity.
        struct Cand<'a>(&'a [Ty]);
        impl super::dispatch::DispatchCandidate for Cand<'_> {
            fn arity(&self) -> usize {
                self.0.len()
            }
        }
        let cand_views: Vec<Cand<'_>> = candidates.iter().map(|(p, _, _)| Cand(p)).collect();

        let raw_result =
            super::dispatch::resolve_overload(&cand_views, applied_args.len(), |ci, pos| {
                self.dispatch_position_match(&candidates[ci].0[pos], &applied_args[pos])
            });
        // If multiple candidates tie across different inline modules, prefer the
        // unique tied candidate defined in the caller's own inline module (or root).
        let result = match raw_result {
            Err(super::dispatch::DispatchError::AmbiguousMethod(ref tied)) => {
                let in_cur: Vec<usize> = tied
                    .iter()
                    .copied()
                    .filter(|&i| candidates[i].2 == cur_mod)
                    .collect();
                if in_cur.len() == 1 {
                    Ok(in_cur[0])
                } else {
                    raw_result
                }
            }
            other => other,
        };

        let arg_tys_str = || {
            applied_args
                .iter()
                .map(|t| t.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let candidates_str = || {
            candidates
                .iter()
                .map(|(p, r, _)| {
                    let ps = p
                        .iter()
                        .map(|t| t.to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("  {}({}) -> {}", name, ps, r)
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        match result {
            Ok(idx) => {
                let (params, ret, _) = &candidates[idx];
                // Infer then coerce so argument-position relaxations such as
                // `&mut T` to `&T` stay authoritative. The extra integer check
                // applies only concrete integer literal ranges from the selected
                // parameter type.
                for (param, arg) in params.iter().zip(args.iter()) {
                    let arg_ty = self.infer_expr(arg);
                    self.check_contextual_integer_arg_expr(arg, param);
                    let _ = self.coerce_arg(param, &arg_ty, span);
                }
                Some(self.apply(ret))
            }
            Err(super::dispatch::DispatchError::NoMatchingMethod) => {
                self.error(
                    TypeError::NoMatchingMethod {
                        name: name.to_string(),
                        arg_tys: arg_tys_str(),
                        candidates: candidates_str(),
                    },
                    span,
                );
                Some(Ty::error())
            }
            Err(super::dispatch::DispatchError::AmbiguousMethod(_tied)) => {
                self.error(
                    TypeError::AmbiguousMethod {
                        name: name.to_string(),
                        arg_tys: arg_tys_str(),
                        candidates: candidates_str(),
                    },
                    span,
                );
                Some(Ty::error())
            }
        }
    }

    fn infer_call(&mut self, func: &ast::Expr, args: &[ast::Expr], span: Span) -> Ty {
        // Multiple dispatch: a name with 2+ candidate definitions is resolved by
        // the argument-type tuple here, before the normal callee-type path. Zero
        // or one candidate falls through unchanged.
        if let Some(ret) = self.try_infer_multi_dispatch(func, args, span) {
            let call_sources = self.call_sources(func);
            self.record_effectful_callee_sources(
                &call_sources,
                &super::effects::EffectRow::empty(),
            );
            return ret;
        }

        // Generic integer vector construction: `Vec2::new(u32, u32) -> Vec2<u32>`,
        // `Vec3::new(u32, u32, u32) -> Vec3<u32>`, `Vec4::new(u32, ...) -> Vec4<u32>`.
        if let ExprKind::Path(path) = &func.kind {
            if path.segments.len() == 2 && path.segments[1].ident.name.as_ref() == "new" {
                let tname = path.segments[0].ident.name.as_ref();
                let want = match tname {
                    "Vec2" => Some(2usize),
                    "Vec3" => Some(3usize),
                    "Vec4" => Some(4usize),
                    _ => None,
                };
                if let Some(arity) = want {
                    if args.len() == arity {
                        if let Some(td) = self.ctx.lookup_type_by_name(tname) {
                            let def_id = td.def_id;
                            let saved_errors = self.errors.len();
                            let arg_tys: Vec<Ty> =
                                args.iter().map(|a| self.infer_expr(a)).collect();
                            let applied: Vec<Ty> = arg_tys.iter().map(|t| self.apply(t)).collect();
                            let first_int = applied.iter().find_map(|t| match &t.kind {
                                TyKind::Int(it) => Some(*it),
                                _ => None,
                            });
                            let all_int_like = applied.iter().all(|t| {
                                matches!(
                                    t.kind,
                                    TyKind::Int(_)
                                        | TyKind::Infer(InferTy {
                                            kind: InferKind::Int,
                                            ..
                                        })
                                        | TyKind::Var(_)
                                )
                            });
                            let has_any_int = first_int.is_some()
                                || applied.iter().any(|t| {
                                    matches!(
                                        t.kind,
                                        TyKind::Infer(InferTy {
                                            kind: InferKind::Int,
                                            ..
                                        })
                                    )
                                });
                            if has_any_int && all_int_like {
                                let elem_ty = match first_int {
                                    Some(int_ty) => Ty::int(int_ty),
                                    None => Ty::fresh_var(),
                                };
                                for a in &arg_tys {
                                    let _ = self.unify(&elem_ty, a, span);
                                }
                                return Ty::adt(def_id, vec![elem_ty]);
                            }
                            self.errors.truncate(saved_errors);
                        }
                    }
                }
            }
        }

        let call_sources = self.call_sources(func);
        self.ctx
            .set_ref_in_call(matches!(func.kind, ExprKind::Ident(_)));
        let func_ty = self.infer_expr(func);
        self.ctx.set_ref_in_call(false);
        let func_ty = self.apply(&func_ty);

        // Auto-deref a reference (or chain of references) to a function
        // pointer: calling `f()` where `f: &fn() -> R` calls the underlying
        // function. This is how `for f in [a, b] { f() }` type-checks, since
        // iterating an array binds each element by reference, so the callee
        // is a `&fn(..)`. Only peel when the target is a concrete function;
        // `&i32`, `&Param`, `&Var`, and friends keep their own arms below.
        let func_ty = {
            let mut target = &func_ty;
            while let TyKind::Ref(_, _, inner) = &target.kind {
                target = inner;
            }
            if matches!(target.kind, TyKind::Fn(_)) {
                target.clone()
            } else {
                func_ty.clone()
            }
        };

        match &func_ty.kind {
            TyKind::Fn(fn_ty) => {
                // A C-style variadic function accepts at least its fixed
                // parameters; the extra arguments are unchecked, as in C.
                let arity_ok = if fn_ty.is_variadic {
                    args.len() >= fn_ty.params.len()
                } else {
                    args.len() == fn_ty.params.len()
                };
                if !arity_ok {
                    self.error(
                        TypeError::ArityMismatch {
                            expected: fn_ty.params.len(),
                            found: args.len(),
                        },
                        span,
                    );
                }

                for (param, arg) in fn_ty.params.iter().zip(args.iter()) {
                    let arg_sources = self.call_sources(arg);
                    let arg_ty = self.infer_expr(arg);
                    self.check_contextual_integer_arg_expr(arg, param);
                    // No-cloning: a linear value may be passed only to a parameter
                    // whose type is exactly that linear type. Resolve the param
                    // BEFORE coercion unifies a generic param to the linear type
                    // (which would mask the escape). A generic/mismatched param
                    // would erase tracking, so reject it.
                    let linear_arg = self.linear_def_of(&arg_ty);
                    let param_pre = self.apply(param);
                    let _ = self.coerce_arg(param, &arg_ty, span);
                    if let Some(d) = linear_arg {
                        let param_ok = matches!(&param_pre.kind, TyKind::Adt(pd, _) if *pd == d);
                        if !param_ok {
                            self.error(
                                TypeError::LinearInUnsupportedPosition {
                                    context: "a generic or mismatched parameter".to_string(),
                                },
                                arg.span,
                            );
                        }
                    }
                    self.record_effectful_argument_sources(param, &arg_sources, &fn_ty.effects);
                }

                // Variadic: infer any extra (unchecked) arguments so internal
                // type errors and effects within them are still recorded.
                if fn_ty.is_variadic && args.len() > fn_ty.params.len() {
                    for arg in args.iter().skip(fn_ty.params.len()) {
                        let _ = self.infer_expr(arg);
                    }
                }

                self.record_effectful_callee_sources(&call_sources, &fn_ty.effects);

                // Interprocedural lifetime: if the function returns a reference,
                // track which argument variables the return borrows from.
                let ret = (*fn_ty.ret).clone();
                if let TyKind::Ref(ref ret_lt, _, _) = &ret.kind {
                    if !fn_ty.lifetime_params.is_empty() {
                        // Lifetime-guided: only track args whose param lifetime
                        // matches the return type's lifetime parameter.
                        let ret_lt_name = ret_lt.as_ref().map(|l| &l.name);
                        for (param_ty, arg) in fn_ty.params.iter().zip(args.iter()) {
                            if let TyKind::Ref(Some(ref param_lt), _, _) = &param_ty.kind {
                                let shares_lifetime = match ret_lt_name {
                                    Some(name) => param_lt.name == *name,
                                    None => true, // elided return: conservative
                                };
                                if shares_lifetime {
                                    if let ExprKind::Ref { expr: inner, .. } = &arg.kind {
                                        if let ExprKind::Ident(ident) = &inner.kind {
                                            self.borrow_state.add_borrow(
                                                Arc::from(ident.name.as_ref()),
                                                None,
                                                false,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        // No explicit lifetime params: apply elision rules.
                        // Count reference parameters to decide which args propagate.
                        let ref_param_indices: Vec<usize> = fn_ty
                            .params
                            .iter()
                            .enumerate()
                            .filter(|(_, p)| matches!(&p.kind, TyKind::Ref(_, _, _)))
                            .map(|(i, _)| i)
                            .collect();

                        if ref_param_indices.len() == 1 {
                            // Elision rule 1: single ref param → return borrows from it
                            let idx = ref_param_indices[0];
                            if let Some(arg) = args.get(idx) {
                                if let ExprKind::Ref { expr: inner, .. } = &arg.kind {
                                    if let ExprKind::Ident(ident) = &inner.kind {
                                        self.borrow_state.add_borrow(
                                            Arc::from(ident.name.as_ref()),
                                            None,
                                            false,
                                        );
                                    }
                                }
                            }
                        } else {
                            // Multiple ref params or none: conservative fallback
                            for arg in args {
                                if let ExprKind::Ref { expr: inner, .. } = &arg.kind {
                                    if let ExprKind::Ident(ident) = &inner.kind {
                                        self.borrow_state.add_borrow(
                                            Arc::from(ident.name.as_ref()),
                                            None,
                                            false,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }

                ret
            }
            TyKind::Var(_) | TyKind::Infer(_) => {
                for source in &call_sources {
                    self.record_call_capability(source);
                }
                // Unknown function type - create fresh types for params and return
                let param_tys: Vec<_> = args.iter().map(|a| self.infer_expr(a)).collect();
                // No-cloning: a linear value passed to an unresolved/generic callee
                // (e.g. the `Some`/`Ok` constructors, whose payload type is generic)
                // escapes tracking. Reject it.
                for (arg, ty) in args.iter().zip(param_tys.iter()) {
                    self.reject_linear_escape(
                        ty,
                        arg.span,
                        "a generic constructor or unresolved call (e.g. Some/Ok)",
                    );
                }
                // Variadic diagnostic builtins (`println`, ...) accept a format
                // string plus any number of args and return unit. Their capability
                // is already recorded above and their args already inferred; do NOT
                // unify the shared binding with this call's fixed arity, or the
                // first call would monomorphize it and the next `println(...)` with
                // a different argument count would fail a spurious `ArityMismatch`.
                if call_sources
                    .iter()
                    .any(|s| is_variadic_print_call(s.rsplit("::").next().unwrap_or(s)))
                {
                    return Ty::unit();
                }
                let ret_ty = Ty::fresh_var();
                let fn_ty = Ty::function(param_tys, ret_ty.clone());
                let _ = self.unify(&func_ty, &fn_ty, span);
                ret_ty
            }
            TyKind::Error => {
                for source in &call_sources {
                    self.record_call_capability(source);
                }
                // Builtins (vec_push, map_insert, ...) resolve to `Error` here and
                // are dispatched by codegen. A linear value passed to such an
                // untracked builtin (e.g. stored into a Vec) escapes no-cloning.
                let mut arg_tys = Vec::with_capacity(args.len());
                for arg in args {
                    let ty = self.infer_expr(arg);
                    self.reject_linear_escape(&ty, arg.span, "a builtin call (e.g. a collection)");
                    arg_tys.push(ty);
                }
                self.free_math_builtin_type(func, args, &arg_tys, span)
                    .unwrap_or_else(Ty::fresh_var)
            }
            // Unit type - cascading from a failed function lookup; suppress error
            TyKind::Tuple(elems) if elems.is_empty() => Ty::fresh_var(),
            // A call on a generic type parameter bound by Fn (`f()` where `f: F`,
            // `F: Fn(...)`) is callable; the bound signature is not tracked here so
            // check leniently and let monomorphization supply the concrete closure.
            TyKind::Param(..) => {
                let arg_tys: Vec<_> = args.iter().map(|a| self.infer_expr(a)).collect();
                for (arg, ty) in args.iter().zip(arg_tys.iter()) {
                    self.reject_linear_escape(
                        ty,
                        arg.span,
                        "a call through a generic function parameter",
                    );
                }
                Ty::fresh_var()
            }
            // A call through `&F` where `F` is a generic type parameter is
            // lenient: the `Fn` bound is not tracked here, so let
            // monomorphization supply the concrete callee (mirrors the bare
            // `TyKind::Param` arm above). This does NOT extend to a reference
            // whose pointee is an unresolved inference variable: `let x = 5;
            // let r = &x; r()` has `r: &{integer}`, which is not a function.
            // Peeling it leniently would accept `(&i32)()` and silently return
            // a fresh type -- a fail-open hole. Such a reference falls through
            // to the `NotCallable` arm below and fails closed.
            TyKind::Ref(_, _, ref inner) if matches!(inner.kind, TyKind::Param(..)) => {
                let arg_tys: Vec<_> = args.iter().map(|a| self.infer_expr(a)).collect();
                for (arg, ty) in args.iter().zip(arg_tys.iter()) {
                    self.reject_linear_escape(
                        ty,
                        arg.span,
                        "a call through a generic function parameter",
                    );
                }
                Ty::fresh_var()
            }
            // A call through `dyn Fn/FnMut/FnOnce` (directly, via `&dyn Fn`, or
            // via `Box<dyn Fn>` / `&Box<dyn Fn>`, which lowers to `*mut dyn Fn`
            // or `&*mut dyn Fn`). Non-Fn trait objects still fail closed below.
            _ if {
                let mut cur = &func_ty;
                loop {
                    match &cur.kind {
                        TyKind::Ref(_, _, inner) | TyKind::Ptr(_, inner) => cur = inner,
                        TyKind::TraitObject(traits) => {
                            break traits
                                .iter()
                                .any(|t| matches!(t.as_ref(), "Fn" | "FnMut" | "FnOnce"));
                        }
                        _ => break false,
                    }
                }
            } =>
            {
                let arg_tys: Vec<_> = args.iter().map(|a| self.infer_expr(a)).collect();
                for (arg, ty) in args.iter().zip(arg_tys.iter()) {
                    self.reject_linear_escape(ty, arg.span, "a call through a `dyn Fn` object");
                }
                Ty::fresh_var()
            }
            _ => {
                self.error(TypeError::NotCallable { ty: func_ty }, span);
                Ty::error()
            }
        }
    }

    // =========================================================================
    // EFFECT INFERENCE
    // =========================================================================

    /// Infer the type of a handle expression.
    ///
    /// A handle expression wraps a body that may perform effects, and provides
    /// handlers that intercept those effects. The handled effects are removed
    /// from the body's effect row.
    fn infer_handle(
        &mut self,
        effect: &ast::Path,
        body: &ast::Block,
        handlers: &[ast::EffectHandler],
        span: Span,
    ) -> Ty {
        // Determine which effect is being handled from the path
        let effect_name = effect
            .last_ident()
            .map(|i| i.name.as_ref().to_string())
            .unwrap_or_default();

        // Save the current effect row
        let saved_effects = self.current_effects.clone();

        // Infer the body with a fresh effect context
        self.current_effects = super::effects::EffectRow::empty();
        let body_ty = self.infer_block(body);
        let body_effects = self.current_effects.clone();

        // Check that handlers cover the operations of the handled effect
        if let Some(effect_def) = self.effect_ctx.get_effect(&effect_name) {
            let defined_ops: Vec<_> = effect_def
                .operations
                .iter()
                .map(|op| op.name.as_ref().to_string())
                .collect();

            // Snapshot each operation's declared parameter types (owned) so the
            // `&self.effect_ctx` borrow is released before the loop below, which
            // calls `&mut self` methods (push_scope, bind_pattern, infer_expr).
            let op_param_tys: Vec<(String, Vec<Ty>)> = effect_def
                .operations
                .iter()
                .map(|op| (op.name.as_ref().to_string(), op.params.clone()))
                .collect();

            // Collect which operations the handlers cover
            let mut handled_ops: Vec<String> = Vec::new();

            for handler in handlers {
                let handler_op = handler.operation.name.as_ref();

                // Check that this operation exists in the effect definition
                if !defined_ops.iter().any(|op| op == handler_op) {
                    self.error(
                        TypeError::UnknownEffectOperation {
                            effect_name: effect_name.clone(),
                            operation: handler_op.to_string(),
                        },
                        handler.span,
                    );
                } else {
                    handled_ops.push(handler_op.to_string());
                }

                // Bind the arm's parameters -- the operation's arguments -- into a
                // fresh scope before inferring the body. Each param takes the
                // declared type of the matching operation parameter, so a param
                // used in a real expression (a call argument, arithmetic) resolves.
                // Without this the body sees the arm params as undefined; a bare
                // println! masked the gap because its args bypass name resolution.
                let op_params: &[Ty] = op_param_tys
                    .iter()
                    .find(|(name, _)| name == handler_op)
                    .map(|(_, tys)| tys.as_slice())
                    .unwrap_or(&[]);
                self.push_scope(ScopeKind::Function);
                for (i, p) in handler.params.iter().enumerate() {
                    let ty = if let Some(ty_ast) = &p.ty {
                        self.lower_type(ty_ast)
                    } else if let Some(t) = op_params.get(i) {
                        t.clone()
                    } else {
                        Ty::fresh_var()
                    };
                    self.bind_pattern(&p.pattern, &ty);
                }
                // Infer the handler body type
                let (tails, plain) = super::resume_tail::tail_resumes(&handler.body);
                if !tails.is_empty() && plain {
                    self.error(TypeError::UnsupportedConstruct { construct: "a handler clause that resumes on some paths only".to_string(), detail: "every exit of a clause that calls `resume` must be `resume(value)`; end each branch with `resume(..)`, or drop `resume` so the clause value ends the `handle`".to_string() }, handler.span);
                }
                let saved_tails = self.resume_tails.replace(tails);
                let _ = self.infer_expr(&handler.body);
                self.resume_tails = saved_tails;
                self.pop_scope();
            }

            // Check for missing handler clauses: all operations must be handled
            for op_name in &defined_ops {
                if !handled_ops.iter().any(|h| h == op_name) {
                    let err = TypeError::MissingHandlerClause {
                        effect_name: effect_name.clone(),
                        operation: op_name.clone(),
                    };
                    let mut err_with_span = TypeErrorWithSpan::new(err, span);
                    err_with_span.help = Some(format!(
                        "add a handler clause for `{}`:\n  {}.{}(params) => |resume| {{\n      // handle the {} operation\n      resume(())\n  }},",
                        op_name, effect_name, op_name, op_name
                    ));
                    self.errors.push(err_with_span);
                }
            }
        } else {
            // Unknown effect -- report the error and still infer handler bodies
            let err = TypeError::UnknownEffect {
                name: effect_name.clone(),
            };
            let mut err_with_span = TypeErrorWithSpan::new(err, span);
            err_with_span.help = Some(format!(
                "define the effect:\n  effect {} {{\n      fn operation_name(params) -> ReturnType,\n  }}",
                effect_name
            ));
            self.errors.push(err_with_span);
            for handler in handlers {
                // Even for an unknown effect, bind the arm params (from their
                // annotations, else fresh vars) so the body's references resolve
                // instead of cascading "undefined variable" onto the real error.
                self.push_scope(ScopeKind::Function);
                for p in &handler.params {
                    let ty = if let Some(ty_ast) = &p.ty {
                        self.lower_type(ty_ast)
                    } else {
                        Ty::fresh_var()
                    };
                    self.bind_pattern(&p.pattern, &ty);
                }
                let _ = self.infer_expr(&handler.body);
                self.pop_scope();
            }
        }

        // Remove the handled effect from the body's effect row
        let handled_effect = super::effects::Effect::new(effect_name.as_str());
        let mut remaining_effects = body_effects;
        remaining_effects.remove(&handled_effect);

        // Restore and merge: caller gets body's remaining (unhandled) effects
        self.current_effects = saved_effects.merge(&remaining_effects);

        body_ty
    }

    /// Infer the type of a perform expression.
    ///
    /// `perform Effect.operation(args)` invokes an effect operation,
    /// adding the effect to the current context and returning the
    /// operation's return type.
    fn infer_perform(
        &mut self,
        effect_ident: &ast::Ident,
        operation_ident: &ast::Ident,
        args: &[ast::Expr],
        span: Span,
    ) -> Ty {
        let effect_name = effect_ident.name.as_ref();
        let operation_name = operation_ident.name.as_ref();

        // Add this effect to the current context
        let effect = super::effects::Effect::new(effect_name);
        self.current_effects.add(effect);

        // Look up the effect definition to find the operation's return type.
        // Clone data we need to avoid borrow conflicts with self.
        let effect_lookup = self.effect_ctx.get_effect(effect_name).map(|def| {
            let op_match = def
                .operations
                .iter()
                .find(|op| op.name.as_ref() == operation_name);
            (
                op_match.map(|op| (op.params.clone(), op.return_ty.clone())),
                def.operations.len(),
            )
        });

        if let Some((op_data, _op_count)) = effect_lookup {
            if let Some((param_tys, return_ty)) = op_data {
                // Check argument count
                if param_tys.len() != args.len() {
                    self.error(
                        TypeError::ArityMismatch {
                            expected: param_tys.len(),
                            found: args.len(),
                        },
                        span,
                    );
                }

                // Type-check arguments against operation parameters
                for (param_ty, arg) in param_tys.iter().zip(args.iter()) {
                    let arg_ty = self.infer_expr(arg);
                    let _ = self.unify(param_ty, &arg_ty, span);
                }

                return return_ty;
            } else {
                let err = TypeError::UnknownEffectOperation {
                    effect_name: effect_name.to_string(),
                    operation: operation_name.to_string(),
                };
                self.error(err, span);
            }
        } else {
            let err = TypeError::UnknownEffect {
                name: effect_name.to_string(),
            };
            let mut err_with_span = TypeErrorWithSpan::new(err, span);
            err_with_span.help = Some(format!(
                "define the effect:\n  effect {} {{\n      fn operation_name(params) -> ReturnType,\n  }}",
                effect_name
            ));
            self.errors.push(err_with_span);
            // Still infer argument types even for unknown effects
            for arg in args {
                let _ = self.infer_expr(arg);
            }
        }

        Ty::fresh_var()
    }

    fn primitive_integer_receiver_ty(ty: &Ty) -> Option<Ty> {
        match &ty.kind {
            TyKind::Int(_) => Some(ty.clone()),
            TyKind::Ref(_, _, inner) if matches!(&inner.kind, TyKind::Int(_)) => {
                Some((**inner).clone())
            }
            _ => None,
        }
    }

    fn option_ty(&self, payload: Ty) -> Option<Ty> {
        self.well_known_types
            .option
            .or_else(|| self.ctx.lookup_type_by_name("Option").map(|ty| ty.def_id))
            .map(|def_id| Ty::adt(def_id, vec![payload]))
    }

    fn unchecked_slice_access(
        &mut self,
        receiver_ty: &Ty,
        method_name: &str,
        args: &[ast::Expr],
        arg_tys: &[Ty],
        span: Span,
    ) -> Option<Ty> {
        let (mutability, elem) = match &receiver_ty.kind {
            TyKind::Ref(_, m, inner) => match &self.apply(inner).kind {
                TyKind::Slice(e) => (*m, (**e).clone()),
                _ => return None,
            },
            _ => return None,
        };
        if self.unsafe_depth == 0 {
            self.error(TypeError::UnsafeOutsideUnsafe, span);
        }
        let want = if method_name == "get_unchecked" { 1 } else { 2 };
        if args.len() != want {
            self.error(
                TypeError::ArityMismatch {
                    expected: want,
                    found: args.len(),
                },
                span,
            );
            return Some(Ty::error());
        }
        let _ = self.coerce_arg(&Ty::int(IntTy::Usize), &arg_tys[0], span);
        if method_name == "get_unchecked" {
            return Some(elem);
        }
        if matches!(mutability, Mutability::Immutable) {
            self.error(
                TypeError::WriteThroughReadOnly {
                    name: "the slice".to_string(),
                },
                span,
            );
        }
        let _ = self.unify(&elem, &arg_tys[1], span);
        Some(Ty::unit())
    }

    fn infer_method_call(
        &mut self,
        receiver: &ast::Expr,
        method: &ast::Ident,
        args: &[ast::Expr],
        span: Span,
    ) -> Ty {
        let receiver_ty = self.infer_expr(receiver);
        let receiver_ty = self.apply(&receiver_ty);
        // No-cloning: a method whose `self` is by-value would move the linear
        // value out of a borrowed receiver (`(&coin).burn()`), and the self-kind
        // is not visible here. Conservatively reject calling a method on a
        // borrowed linear value (a plain linear receiver is consumed as usual).
        if let TyKind::Ref(_, _, inner) = &receiver_ty.kind {
            self.reject_linear_escape(inner, span, "a method call on a borrowed linear value");
        }
        let method_source = self.method_call_source(&receiver_ty, method.name.as_ref());

        // Infer argument types
        let arg_tys: Vec<_> = args.iter().map(|a| self.infer_expr(a)).collect();

        // Error type - silently accept any method call to prevent cascading errors
        if matches!(&receiver_ty.kind, TyKind::Error) {
            return Ty::error();
        }

        // Try to look up method in impl blocks using trait resolver.
        // Auto-deref through chains of references and raw/Box pointers
        // (e.g. `&mut *mut dyn Trait` -> `*mut dyn Trait` -> `dyn Trait`).
        let derefed_ty = match &receiver_ty.kind {
            TyKind::Ref(_, _, inner) => Some(inner.as_ref().clone()),
            TyKind::Ptr(_, inner) => Some(inner.as_ref().clone()),
            _ => None,
        };
        let mut method_result = self.lookup_method(&receiver_ty, method.name.as_ref());
        if method_result.is_none() {
            let mut cur = receiver_ty.clone();
            for _ in 0..8 {
                let next = match &cur.kind {
                    TyKind::Ref(_, _, inner) | TyKind::Ptr(_, inner) => self.apply(inner),
                    _ => break,
                };
                if let Some(found) = self.lookup_method(&next, method.name.as_ref()) {
                    method_result = Some(found);
                    break;
                }
                cur = next;
            }
        }

        if let Some(method_ty) = method_result {
            // Vector scalar clamp overload: `Vec2`/`Vec3`/`Vec4::clamp(min: f32, max: f32) -> VecN`
            if method.name.as_ref() == "clamp" && args.len() == 2 {
                let is_vec_recv = matches!(&receiver_ty.kind, TyKind::Adt(did, _) if self.ctx.lookup_type(*did).is_some_and(|td| matches!(td.name.as_ref(), "Vec2" | "Vec3" | "Vec4")));
                let args_are_scalar = arg_tys.iter().all(|t| {
                    let a = self.apply(t);
                    matches!(
                        a.kind,
                        TyKind::Float(_)
                            | TyKind::Infer(InferTy {
                                kind: InferKind::Float,
                                ..
                            })
                    )
                });
                if is_vec_recv && args_are_scalar {
                    for arg_ty in &arg_tys {
                        let _ = self.unify(&Ty::float(FloatTy::F32), arg_ty, span);
                    }
                    return receiver_ty.clone();
                }
            }
            // Unify with expected function type
            match &method_ty.kind {
                TyKind::Fn(fn_ty) => {
                    // Check arity (method params don't include self)
                    if fn_ty.params.len() != arg_tys.len() {
                        self.error(
                            TypeError::ArityMismatch {
                                expected: fn_ty.params.len(),
                                found: arg_tys.len(),
                            },
                            span,
                        );
                    }
                    // Infer then coerce so argument-position relaxations stay
                    // authoritative; only concrete integer parameter contexts
                    // add literal range diagnostics.
                    for (param, arg) in fn_ty.params.iter().zip(args.iter()) {
                        let arg_ty = self.infer_expr(arg);
                        self.check_contextual_integer_arg_expr(arg, param);
                        let _ = self.coerce_arg(param, &arg_ty, span);
                    }
                    if !fn_ty.effects.is_empty() {
                        self.current_effects = self.current_effects.merge(&fn_ty.effects);
                        for effect in &fn_ty.effects.effects {
                            if super::capabilities::is_capability_effect(effect.name.as_ref()) {
                                self.record_propagated_effect_source(
                                    effect.name.as_ref(),
                                    &method_source,
                                );
                            }
                        }
                    }
                    return (*fn_ty.ret).clone();
                }
                _ => {}
            }
        }

        // Check for common built-in methods.
        // This handles methods on primitive types, standard library types,
        // and well-known patterns that don't require explicit trait impls.
        let method_name = method.name.as_ref();

        // Helper: check if type is an integer or float type
        let is_int = match &receiver_ty.kind {
            TyKind::Int(_) => true,
            TyKind::Ref(_, _, inner) => matches!(&inner.kind, TyKind::Int(_)),
            _ => false,
        };
        let is_float = match &receiver_ty.kind {
            TyKind::Float(_) => true,
            TyKind::Ref(_, _, inner) => matches!(&inner.kind, TyKind::Float(_)),
            _ => false,
        };
        let is_numeric = is_int || is_float;

        // Units: when the receiver or an argument carries a unit, the method's
        // dimension rule decides the result (`types/unit_methods.rs`).
        if is_float {
            let receiver_dim = self.float_unit_dim(&receiver_ty);
            let arg_dims: Vec<_> = arg_tys.iter().map(|t| self.float_unit_dim(t)).collect();
            let exponent = args
                .first()
                .and_then(super::unit_methods::literal_integer_exponent);
            if let Some(rule) =
                super::unit_methods::float_method(method_name, receiver_dim, &arg_dims, exponent)
            {
                return match rule {
                    Ok(dim) => {
                        let mut out = match &receiver_ty.kind {
                            TyKind::Ref(_, _, inner) => inner.as_ref().clone(),
                            _ => receiver_ty.clone(),
                        };
                        out.unit_dim = dim;
                        if method_name == "sin_cos" {
                            Ty::tuple(vec![out.clone(), out])
                        } else {
                            out
                        }
                    }
                    Err(e) => {
                        self.error(e, span);
                        Ty::error()
                    }
                };
            }
        }

        if let Some(returns_option) =
            supported_explicit_integer_arithmetic_method_returns_option(method_name)
        {
            if let Some(int_ty) = Self::primitive_integer_receiver_ty(&receiver_ty) {
                if args.len() != 1 {
                    self.error(
                        TypeError::ArityMismatch {
                            expected: 1,
                            found: args.len(),
                        },
                        span,
                    );
                    return Ty::error();
                }
                if let (Some(arg), Some(arg_ty)) = (args.first(), arg_tys.first()) {
                    self.check_contextual_integer_arg_expr(arg, &int_ty);
                    let _ = self.coerce_arg(&int_ty, arg_ty, span);
                }
                if returns_option {
                    if let Some(option_ty) = self.option_ty(int_ty) {
                        return option_ty;
                    }
                    self.error(
                        TypeError::UnsupportedConstruct {
                            construct: format!(".{method_name}() on a primitive integer"),
                            detail: "checked primitive integer arithmetic requires the built-in \
                                     `Option<T>` type to be available"
                                .to_string(),
                        },
                        span,
                    );
                    return Ty::error();
                }
                return int_ty;
            }
        }

        if is_int && is_unsupported_explicit_integer_arithmetic_method(method_name) {
            self.error(
                TypeError::UnsupportedConstruct {
                    construct: format!(".{method_name}() on a primitive integer"),
                    detail: "this explicit primitive integer arithmetic method is not implemented; \
                             supported primitive methods are wrapping/checked/saturating add, sub, and mul"
                        .to_string(),
                },
                span,
            );
            return Ty::error();
        }

        // `xs.get_unchecked(i)` / `xs.set_unchecked(i, v)` on a slice: an element
        // access with no bounds check, for loops whose range the program has
        // already checked once (the check hoisted by hand). Like any access the
        // compiler cannot prove in bounds, it needs `unsafe`; the write needs a
        // `&mut [T]`.
        if matches!(method_name, "get_unchecked" | "set_unchecked") {
            if let Some(ty) =
                self.unchecked_slice_access(&receiver_ty, method_name, args, &arg_tys, span)
            {
                return ty;
            }
        }

        match method_name {
            // =================================================================
            // COLLECTION / SEQUENCE METHODS
            // =================================================================
            "len" | "capacity" => {
                match &receiver_ty.kind {
                    TyKind::Array(_, _) | TyKind::Slice(_) | TyKind::Str => {
                        return Ty::int(IntTy::Usize);
                    }
                    TyKind::Ref(_, _, inner) => match &inner.kind {
                        TyKind::Array(_, _) | TyKind::Slice(_) | TyKind::Str => {
                            return Ty::int(IntTy::Usize);
                        }
                        _ => {}
                    },
                    _ => {}
                }
                // Fallthrough: also works on Vec, HashMap, String, etc.
                return Ty::int(IntTy::Usize);
            }
            "is_empty" => return Ty::bool(),
            "contains" | "contains_key" | "starts_with" | "ends_with" => return Ty::bool(),
            "clone" | "copy" => {
                // `.clone()` through a reference `&T` returns the cloned inner
                // value `T`, not `&T` (avoids `&?T` occurring in `?T` and
                // matches Rust's `Clone` auto-deref semantics).
                if method_name == "clone" {
                    if let TyKind::Ref(_, _, inner) = &receiver_ty.kind {
                        return inner.as_ref().clone();
                    }
                }
                return receiver_ty.clone();
            }
            "to_string" | "to_owned" | "to_json" => return Ty::str(),
            "as_str" => return Ty::str(),
            "as_ref" | "as_mut" => {
                let is_mut = method_name == "as_mut";
                let ref_mut = if is_mut {
                    Mutability::Mutable
                } else {
                    Mutability::Immutable
                };
                let applied_recv = self.apply(&receiver_ty);
                let inner_recv = match &applied_recv.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => applied_recv,
                };
                if let TyKind::Adt(def_id, substs) = &inner_recv.kind {
                    let is_option = Some(*def_id) == self.well_known_types.option
                        || super::ty::def_name(*def_id).as_deref() == Some("Option")
                        || self
                            .ctx
                            .lookup_type(*def_id)
                            .is_some_and(|td| td.name.as_ref() == "Option");
                    if is_option && !substs.is_empty() {
                        let ref_inner = Ty::reference(None, ref_mut, substs[0].clone());
                        if let Some(res) = self.option_ty(ref_inner.clone()) {
                            return res;
                        }
                        return Ty::new(TyKind::Adt(*def_id, vec![ref_inner]));
                    }
                    let is_result = Some(*def_id) == self.well_known_types.result
                        || super::ty::def_name(*def_id).as_deref() == Some("Result")
                        || self
                            .ctx
                            .lookup_type(*def_id)
                            .is_some_and(|td| td.name.as_ref() == "Result");
                    if is_result && substs.len() >= 2 {
                        let ok_ref = Ty::reference(None, ref_mut, substs[0].clone());
                        let err_ref = Ty::reference(None, ref_mut, substs[1].clone());
                        return Ty::new(TyKind::Adt(*def_id, vec![ok_ref, err_ref]));
                    }
                }
                if is_mut || matches!(inner_recv.kind, TyKind::Infer(_) | TyKind::Var(_)) {
                    return Ty::fresh_var();
                }
                return Ty::str();
            }
            "parse_int" => return Ty::int(IntTy::I64),
            "parse_float" => return Ty::float(FloatTy::F64),

            // Collection mutators - return unit
            "push" => {
                if let Some(arg_ty) = arg_tys.first() {
                    let applied_recv = self.apply(&receiver_ty);
                    let inner_recv = match &applied_recv.kind {
                        TyKind::Ref(_, _, inner) => self.apply(inner),
                        _ => applied_recv,
                    };
                    match &inner_recv.kind {
                        TyKind::Var(_) if !matches!(self.apply(arg_ty).kind, TyKind::Char) => {
                            let vec_ty = Ty::vec(arg_ty.clone());
                            let _ = self.unifier.unify(&inner_recv, &vec_ty);
                        }
                        TyKind::Adt(def_id, substs)
                            if substs.len() == 1
                                && (*def_id == DefId::DUMMY
                                    || self
                                        .ctx
                                        .lookup_type(*def_id)
                                        .is_some_and(|td| td.name.as_ref() == "Vec")) =>
                        {
                            let _ = self.unifier.unify(&substs[0], arg_ty);
                        }
                        _ => {}
                    }
                }
                return Ty::unit();
            }
            "push_str"
            | "push_back"
            | "push_front"
            | "insert"
            | "extend"
            | "extend_from_slice"
            | "extend_from_within"
            | "copy_from_slice"
            | "clear"
            | "truncate"
            | "sort"
            | "sort_by"
            | "sort_by_key"
            | "sort_unstable"
            | "sort_unstable_by"
            | "sort_unstable_by_key"
            | "reverse"
            | "reserve"
            | "shrink_to_fit"
            | "retain"
            | "dedup"
            | "set"
            | "store"
            | "release"
            | "resize"
            | "resize_with"
            | "fill"
            | "fill_with" => {
                return Ty::unit();
            }
            "rotate_left" | "rotate_right" if !is_int => {
                return Ty::unit();
            }
            // Slice/array concatenation: `[&[T]; N].concat()` -> `Vec<T>`
            "concat" => {
                let outer = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                if let TyKind::Array(elem, _) | TyKind::Slice(elem) = &outer.kind {
                    let elem_applied = self.apply(elem);
                    let inner = match &elem_applied.kind {
                        TyKind::Ref(_, _, i) => self.apply(i),
                        _ => elem_applied,
                    };
                    match &inner.kind {
                        TyKind::Slice(item) | TyKind::Array(item, _) => {
                            return Ty::vec(item.as_ref().clone());
                        }
                        TyKind::Adt(def_id, substs)
                            if (*def_id == DefId::DUMMY
                                || super::ty::def_name(*def_id).as_deref() == Some("Vec"))
                                && substs.len() == 1 =>
                        {
                            return Ty::vec(substs[0].clone());
                        }
                        TyKind::Str => return Ty::str(),
                        _ => {}
                    }
                }
                return Ty::fresh_var();
            }

            // Collection accessors - return element or fresh var
            "pop" | "pop_front" | "pop_back" => return Ty::fresh_var(),
            "remove" | "swap_remove" => return Ty::fresh_var(),
            "get" | "get_mut" | "first" | "first_mut" | "last" | "last_mut" | "front" | "back" => {
                let is_mut = method_name.ends_with("_mut");
                let ref_mut = if is_mut {
                    Mutability::Mutable
                } else {
                    Mutability::Immutable
                };
                let applied_recv = self.apply(&receiver_ty);
                let inner_recv = match &applied_recv.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => applied_recv,
                };
                // In BuildLang (SPECIFICATION.md 7.7), `HashMap::get(k)` can be
                // used both directly as `V` (`let t = m.get(k); t.field`) and in
                // `match m.get(k) { Some(v) => ..., None => ... }`, so keep `get`
                // polymorphic (`fresh_var`) and narrow `get_mut` to `Option<&mut V>`.
                if method_name == "get_mut" {
                    if let TyKind::Adt(def_id, substs) = &inner_recv.kind {
                        let is_map = (*def_id == DefId::DUMMY && substs.len() == 2)
                            || matches!(
                                super::ty::def_name(*def_id).as_deref(),
                                Some("HashMap" | "BTreeMap")
                            )
                            || self.ctx.lookup_type(*def_id).is_some_and(|td| {
                                matches!(td.name.as_ref(), "HashMap" | "BTreeMap")
                            });
                        if is_map && substs.len() >= 2 {
                            let val_ref = Ty::reference(None, ref_mut, substs[1].clone());
                            if let Some(opt) = self.option_ty(val_ref) {
                                return opt;
                            }
                        }
                    }
                }
                return Ty::fresh_var();
            }
            "entry" => {
                return Ty::fresh_var();
            }
            "split" | "splitn" | "rsplit" | "split_once" | "rsplit_once" | "split_whitespace"
            | "split_at" | "split_at_mut" | "chunks" | "chunks_mut" | "chunks_exact"
            | "windows" | "lines" | "drain" | "splice" => {
                return Ty::fresh_var();
            }
            "binary_search" | "binary_search_by" | "binary_search_by_key" => {
                return Ty::fresh_var();
            }
            "join" => return Ty::str(),
            // `v.as_ptr()` / `v.as_mut_ptr()` on a `Vec<T>` (or a reference to
            // one): a raw pointer to the element buffer, for the C ABI.
            "as_ptr" | "as_mut_ptr" if args.is_empty() => {
                let vec_ty = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => inner.as_ref(),
                    _ => &receiver_ty,
                };
                if let TyKind::Adt(def_id, substs) = &vec_ty.kind {
                    if *def_id == DefId::DUMMY && substs.len() == 1 {
                        let m = if method_name == "as_ptr" {
                            Mutability::Immutable
                        } else {
                            Mutability::Mutable
                        };
                        return Ty::ptr(m, substs[0].clone());
                    }
                }
            }
            "to_vec" => {
                let inner = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                match &inner.kind {
                    TyKind::Slice(elem) | TyKind::Array(elem, _) => {
                        return Ty::vec(elem.as_ref().clone());
                    }
                    _ => return Ty::fresh_var(),
                }
            }
            "with_capacity" | "from_slice" | "into_vec" | "into_boxed_slice" => {
                return Ty::fresh_var();
            }

            // =================================================================
            // ITERATOR METHODS
            // =================================================================
            "as_bytes" if args.is_empty() => {
                let inner = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                let is_str_like = matches!(&inner.kind, TyKind::Str)
                    || matches!(&inner.kind, TyKind::Adt(def_id, _) if self.ctx.lookup_type(*def_id).is_some_and(|td| td.name.as_ref() == "String"));
                if is_str_like {
                    return Ty::reference(
                        None,
                        Mutability::Immutable,
                        Ty::slice(Ty::int(IntTy::U8)),
                    );
                }
                return Ty::fresh_var();
            }
            "iter" | "iter_mut" | "into_iter" | "values" | "values_mut" | "keys" | "into_keys"
            | "into_values" | "chars" | "bytes" => {
                return Ty::fresh_var();
            }
            "map" | "filter" | "filter_map" | "flat_map" | "and_then" | "or_else" | "map_err"
            | "take" | "skip" | "take_while" | "skip_while" | "chain" | "zip" | "enumerate"
            | "peekable" | "cycle" | "step_by" | "inspect" | "fuse" | "scan" => {
                return Ty::fresh_var();
            }
            "collect" | "fold" | "reduce" => return Ty::fresh_var(),
            "sum" | "product" => return Ty::fresh_var(),
            "count" => return Ty::int(IntTy::Usize),
            "any" | "all" => return Ty::bool(),
            "find" | "find_map" | "position" | "rposition" => return Ty::fresh_var(),
            "next" | "peek" | "next_back" if !is_numeric => {
                return Ty::fresh_var();
            }
            "min" | "max" | "min_by" | "max_by" | "min_by_key" | "max_by_key" if !is_numeric => {
                return Ty::fresh_var();
            }
            "for_each" => return Ty::unit(),

            // =================================================================
            // OPTION / RESULT METHODS
            // =================================================================
            "unwrap" | "expect" => {
                if let TyKind::Adt(def_id, substs) = &receiver_ty.kind {
                    if (Some(*def_id) == self.well_known_types.option
                        || Some(*def_id) == self.well_known_types.result)
                        && !substs.is_empty()
                    {
                        return substs[0].clone();
                    }
                }
                return Ty::fresh_var();
            }
            "unwrap_or" | "unwrap_or_else" | "unwrap_or_default" => {
                if let TyKind::Adt(def_id, substs) = &receiver_ty.kind {
                    if (Some(*def_id) == self.well_known_types.option
                        || Some(*def_id) == self.well_known_types.result)
                        && !substs.is_empty()
                    {
                        return substs[0].clone();
                    }
                }
                return Ty::fresh_var();
            }
            "ok" | "err" => return Ty::fresh_var(), // Result → Option conversion
            "ok_or" | "ok_or_else" => return Ty::fresh_var(),
            // `opt.or(other)` keeps the receiver's Option type.
            "or" if matches!(&receiver_ty.kind, TyKind::Adt(def_id, _)
                if Some(*def_id) == self.well_known_types.option) =>
            {
                return receiver_ty.clone();
            }
            "is_some" | "is_none" | "is_ok" | "is_err" => return Ty::bool(),
            "copied" | "cloned" => {
                let opt_ty = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                if let TyKind::Adt(def_id, substs) = &opt_ty.kind {
                    if Some(*def_id) == self.well_known_types.option && !substs.is_empty() {
                        let elem = self.apply(&substs[0]);
                        let owned = match &elem.kind {
                            TyKind::Ref(_, _, inner) => inner.as_ref().clone(),
                            _ => elem,
                        };
                        if let Some(res) = self.option_ty(owned) {
                            return res;
                        }
                    }
                }
                return Ty::fresh_var();
            }
            "as_deref" => {
                let opt_ty = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                if let TyKind::Adt(def_id, substs) = &opt_ty.kind {
                    if Some(*def_id) == self.well_known_types.option && !substs.is_empty() {
                        let inner = self.apply(&substs[0]);
                        let deref_target = match &inner.kind {
                            TyKind::Str => Ty::str(),
                            TyKind::Adt(id, _)
                                if self
                                    .ctx
                                    .lookup_type(*id)
                                    .is_some_and(|td| td.name.as_ref() == "String") =>
                            {
                                Ty::str()
                            }
                            _ => Ty::reference(None, Mutability::Immutable, inner),
                        };
                        if let Some(res) = self.option_ty(deref_target) {
                            return res;
                        }
                    }
                }
                return Ty::fresh_var();
            }
            "is_null"
                if matches!(&receiver_ty.kind, TyKind::Ptr(_, _))
                    || matches!(
                        derefed_ty.as_ref().map(|t| &t.kind),
                        Some(TyKind::Ptr(_, _))
                    ) =>
            {
                return Ty::bool();
            }

            // =================================================================
            // INTEGER METHODS
            // =================================================================
            "leading_zeros" | "trailing_zeros" | "count_ones" | "count_zeros" | "leading_ones"
            | "trailing_ones"
                if is_int =>
            {
                return Ty::int(IntTy::U32);
            }
            "rotate_left" | "rotate_right" | "swap_bytes" | "reverse_bits" if is_int => {
                return receiver_ty.clone();
            }
            "to_le_bytes" | "to_be_bytes" | "to_ne_bytes" if is_int => {
                return Ty::fresh_var(); // returns [u8; N]
            }
            "from_le_bytes" | "from_be_bytes" | "from_ne_bytes" if is_int => {
                return receiver_ty.clone();
            }
            "pow" if is_int => return receiver_ty.clone(),
            "abs" | "div_euclid" | "rem_euclid" if is_int => return receiver_ty.clone(),
            "to_le" | "to_be" | "to_ne" if is_int => return receiver_ty.clone(),
            "is_power_of_two" if is_int => return Ty::bool(),
            "next_power_of_two" if is_int => return receiver_ty.clone(),
            "partial_cmp" | "cmp" if is_int => return Ty::fresh_var(),
            "cmp" if matches!(receiver_ty.kind, TyKind::Adt(_, _)) => return Ty::fresh_var(),
            "partial_cmp" if matches!(receiver_ty.kind, TyKind::Adt(_, _)) => {
                return Ty::fresh_var();
            }
            // Raw pointer methods (`*const T`, `*mut T`)
            "offset_from" | "byte_offset_from"
                if matches!(&receiver_ty.kind, TyKind::Ptr(_, _)) =>
            {
                return Ty::int(IntTy::Isize);
            }
            "add" | "sub" | "offset" | "wrapping_add" | "wrapping_sub" | "wrapping_offset"
                if matches!(&receiver_ty.kind, TyKind::Ptr(_, _)) =>
            {
                return receiver_ty.clone();
            }
            "cast" if matches!(&receiver_ty.kind, TyKind::Ptr(_, _)) => {
                return Ty::fresh_var();
            }
            "is_null" if matches!(&receiver_ty.kind, TyKind::Ptr(_, _)) => {
                return Ty::bool();
            }

            // =================================================================
            // FLOAT METHODS
            // =================================================================
            "abs" | "sqrt" | "cbrt" | "ceil" | "floor" | "round" | "trunc" | "fract" | "signum"
            | "recip" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh"
            | "tanh" | "asinh" | "acosh" | "atanh" | "exp" | "exp2" | "ln" | "log2" | "log10"
            | "to_radians" | "to_degrees"
                if is_float =>
            {
                return receiver_ty.clone();
            }
            "powi" | "powf" | "log" | "atan2" | "hypot" | "copysign" | "clamp" | "min" | "max"
            | "mul_add" | "div_euclid" | "rem_euclid"
                if is_float =>
            {
                return receiver_ty.clone();
            }
            "is_nan" | "is_infinite" | "is_finite" | "is_normal" | "is_sign_positive"
            | "is_sign_negative"
                if is_float =>
            {
                return Ty::bool();
            }
            "sin_cos" if is_float => {
                return Ty::tuple(vec![receiver_ty.clone(), receiver_ty.clone()]);
            }
            "partial_cmp" if is_float => {
                return Ty::fresh_var(); // Returns Option<Ordering>
            }
            "total_cmp" if is_float => {
                return Ty::fresh_var(); // Returns Ordering
            }
            "to_int32" if is_float => return Ty::int(IntTy::I32),
            "to_uint32" if is_float => return Ty::int(IntTy::U32),
            "fmod_or_zero" | "div_or_zero" if is_float => return receiver_ty.clone(),
            "to_bits" if is_float => {
                return if matches!(receiver_ty.kind, TyKind::Float(FloatTy::F32)) {
                    Ty::int(IntTy::U32)
                } else {
                    Ty::int(IntTy::U64)
                };
            }
            "to_le_bytes" | "to_be_bytes" | "to_ne_bytes" if is_float => {
                return if matches!(receiver_ty.kind, TyKind::Float(FloatTy::F32)) {
                    Ty::array(Ty::int(IntTy::U8), 4)
                } else {
                    Ty::array(Ty::int(IntTy::U8), 8)
                };
            }
            "encode_utf8" if matches!(&receiver_ty.kind, TyKind::Char) => {
                return Ty::reference(None, Mutability::Mutable, Ty::str());
            }
            "to_int_unchecked" if is_float => return Ty::fresh_var(),
            "classify" if is_float => return Ty::fresh_var(),

            // Numeric methods that work on any numeric type
            "abs" | "min" | "max" | "clamp" if is_numeric => {
                return receiver_ty.clone();
            }

            // =================================================================
            // STRING METHODS
            // =================================================================
            "trim" | "trim_start" | "trim_end" | "trim_matches" | "trim_start_matches"
            | "trim_end_matches" | "to_uppercase" | "to_lowercase" | "to_ascii_uppercase"
            | "to_ascii_lowercase" | "replace" | "replacen" | "char_at" | "substring"
            | "sha256" => {
                return Ty::str();
            }
            "index_of" => return Ty::int(IntTy::I64),
            "repeat" => {
                let inner = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                match &inner.kind {
                    TyKind::Slice(elem) | TyKind::Array(elem, _) => {
                        let vec_def_id = self
                            .ctx
                            .lookup_type_by_name("Vec")
                            .map(|td| td.def_id)
                            .unwrap_or(DefId::new(0, u32::MAX));
                        return Ty::adt(vec_def_id, vec![(**elem).clone()]);
                    }
                    TyKind::Adt(def, args)
                        if self
                            .ctx
                            .lookup_type(*def)
                            .is_some_and(|td| td.name.as_ref() == "Vec")
                            && args.len() == 1 =>
                    {
                        return inner;
                    }
                    _ => return Ty::str(),
                }
            }
            "eq_ignore_ascii_case" => {
                let inner = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                if matches!(&inner.kind, TyKind::Str)
                    || matches!(
                        &inner.kind,
                        TyKind::Adt(def, _)
                            if self.ctx.lookup_type(*def).is_some_and(|td| td.name.as_ref() == "String")
                    )
                {
                    return Ty::bool();
                }
            }
            "matches" => {
                let inner = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                if matches!(&inner.kind, TyKind::Str)
                    || matches!(
                        &inner.kind,
                        TyKind::Adt(def, _)
                            if self.ctx.lookup_type(*def).is_some_and(|td| td.name.as_ref() == "String")
                    )
                {
                    return Ty::vec(Ty::str());
                }
            }
            "as_slice" => {
                let inner = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                match &inner.kind {
                    TyKind::Array(elem, _) | TyKind::Slice(elem) => {
                        return Ty::new(TyKind::Ref(
                            None,
                            Mutability::Immutable,
                            Box::new(Ty::slice(elem.as_ref().clone())),
                        ));
                    }
                    TyKind::Adt(def, args)
                        if args.len() == 1
                            && (*def == DefId::DUMMY
                                || self
                                    .ctx
                                    .lookup_type(*def)
                                    .is_some_and(|td| td.name.as_ref() == "Vec")) =>
                    {
                        return Ty::new(TyKind::Ref(
                            None,
                            Mutability::Immutable,
                            Box::new(Ty::slice(args[0].clone())),
                        ));
                    }
                    _ => {}
                }
            }
            "parse" => return Ty::fresh_var(),
            "rfind" if matches!(&receiver_ty.kind, TyKind::Str | TyKind::Ref(_, _, _)) => {
                return Ty::fresh_var();
            }
            "strip_prefix" | "strip_suffix" => {
                let inner = match &receiver_ty.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => receiver_ty.clone(),
                };
                let is_str_like = matches!(&inner.kind, TyKind::Str)
                    || matches!(
                        &inner.kind,
                        TyKind::Adt(id, _)
                            if self
                                .ctx
                                .lookup_type(*id)
                                .is_some_and(|td| td.name.as_ref() == "String")
                    );
                if is_str_like {
                    if let Some(opt_str) = self.option_ty(Ty::str()) {
                        return opt_str;
                    }
                    return Ty::fresh_var();
                }
            }
            "is_ascii"
            | "is_ascii_alphanumeric"
            | "is_ascii_alphabetic"
            | "is_ascii_digit"
            | "is_ascii_lowercase"
            | "is_ascii_uppercase"
            | "is_ascii_whitespace"
            | "is_ascii_punctuation"
            | "is_char_boundary"
            | "is_alphanumeric"
            | "is_alphabetic"
            | "is_numeric"
            | "is_whitespace"
            | "is_lowercase"
            | "is_uppercase"
            | "is_control"
            | "is_digit"
            | "is_ascii_control"
            | "is_ascii_graphic"
            | "is_ascii_hexdigit" => {
                return Ty::bool();
            }
            "len_utf8" | "len_utf16" => {
                return Ty::int(IntTy::Usize);
            }
            "char_indices" => {
                return Ty::fresh_var(); // Iterator - return fresh var for now
            }
            "components" | "to_path_buf" => {
                return Ty::fresh_var(); // Path methods
            }
            "is_dir" | "is_file" | "is_absolute" | "is_relative" | "exists" => {
                return Ty::bool();
            }
            "map_or" => {
                return Ty::fresh_var(); // Combinator methods
            }

            // =================================================================
            // FORMATTING & I/O
            // =================================================================
            "write_str" | "write_fmt" | "write" | "write_all" | "flush" => {
                return Ty::fresh_var();
            }
            "read" | "read_exact" | "read_to_string" | "read_to_end" | "read_line" => {
                return Ty::fresh_var();
            }

            // =================================================================
            // CONVERSION / UTILITY
            // =================================================================
            "into" | "from" | "try_into" | "try_from" => return Ty::fresh_var(),
            "default" => return Ty::fresh_var(),
            "hash" => return Ty::unit(),
            "fmt" | "display" | "debug" => return Ty::fresh_var(),
            "serialize" | "deserialize" => return Ty::fresh_var(),

            // =================================================================
            // CONCURRENCY / SYNC
            // =================================================================
            "lock" | "try_lock" | "try_read" | "try_write" => {
                return Ty::fresh_var();
            }
            "send" | "recv" | "try_send" | "try_recv" => return Ty::fresh_var(),
            "spawn" => return Ty::fresh_var(),
            "load" | "fetch_add" | "fetch_sub" | "compare_exchange" | "compare_and_swap"
            | "swap" => {
                return Ty::fresh_var();
            }

            // =================================================================
            // TIME
            // =================================================================
            "elapsed" | "duration_since" => return Ty::fresh_var(),
            "as_secs" | "as_millis" | "as_micros" | "as_nanos" => {
                return Ty::int(IntTy::U64);
            }
            "as_secs_f64" | "as_secs_f32" => return Ty::float(FloatTy::F64),

            // =================================================================
            // MATH / MATRIX
            // =================================================================
            "inverse" | "transpose" | "determinant" | "adjugate" | "multiply" | "transform"
            | "apply" | "normalize" | "cross" | "reflect" | "lerp" | "slerp" | "nlerp" => {
                return receiver_ty.clone();
            }
            "length" | "magnitude" | "norm" | "dot" | "distance" => {
                return Ty::float(FloatTy::F64);
            }

            _ => {}
        }

        // For unresolved inference variables (?T or &?T), allow any method call
        // and return a fresh variable. This prevents cascading errors
        // when the concrete type isn't known yet.
        if matches!(&receiver_ty.kind, TyKind::Var(_) | TyKind::Infer(_)) {
            return Ty::fresh_var();
        }
        if let Some(ref dt) = derefed_ty {
            if matches!(&dt.kind, TyKind::Var(_) | TyKind::Infer(_)) {
                return Ty::fresh_var();
            }
        }

        // Method not found - report error but return fresh variable to continue inference
        self.error(
            TypeError::UndefinedMethod {
                ty: receiver_ty,
                method: method.name.to_string(),
            },
            span,
        );
        Ty::fresh_var()
    }

    // =========================================================================
    // CONTROL FLOW INFERENCE
    // =========================================================================

    fn infer_if(
        &mut self,
        condition: &ast::Expr,
        then_branch: &ast::Block,
        else_branch: Option<&ast::Expr>,
        span: Span,
    ) -> Ty {
        let cond_ty = self.infer_expr(condition);
        let _ = self.unify(&cond_ty, &Ty::bool(), span);
        let pre_branch_sources = self.source_bindings.clone();
        let pre_branch_linear = self.linear_slots.clone();

        let then_ty = self.infer_block(then_branch);
        let then_sources = self.source_bindings.clone();
        let then_linear = self.linear_slots.clone();

        if let Some(else_expr) = else_branch {
            self.source_bindings = pre_branch_sources.clone();
            self.linear_slots = pre_branch_linear.clone();
            let else_ty = self.infer_expr(else_expr);
            let else_sources = self.source_bindings.clone();
            let else_linear = self.linear_slots.clone();
            // Coerce `&Vec<T>` + `&[U; N]` (such as `&[]`) to `&[T]`.
            let slice_coercion = {
                let ta = self.apply(&then_ty);
                let ea = self.apply(&else_ty);
                let vec_elem = |t: &Ty| -> Option<(Mutability, Ty)> {
                    if let TyKind::Ref(_, m, inner) = &t.kind {
                        let inner_a = self.apply(inner);
                        if let TyKind::Adt(did, args) = &inner_a.kind {
                            if args.len() == 1
                                && (*did == DefId::DUMMY
                                    || self
                                        .ctx
                                        .lookup_type(*did)
                                        .is_some_and(|td| td.name.as_ref() == "Vec"))
                            {
                                return Some((*m, args[0].clone()));
                            }
                        }
                    }
                    None
                };
                let arr_elem = |t: &Ty| -> Option<(Mutability, Ty)> {
                    if let TyKind::Ref(_, m, inner) = &t.kind {
                        let inner_a = self.apply(inner);
                        if let TyKind::Array(elem, _) | TyKind::Slice(elem) = &inner_a.kind {
                            return Some((*m, (**elem).clone()));
                        }
                    }
                    None
                };
                if let (Some((_, ve)), Some((_, ae))) = (vec_elem(&ta), arr_elem(&ea)) {
                    let _ = self.unify(&ve, &ae, span);
                    Some(Ty::reference(None, Mutability::Immutable, Ty::slice(ve)))
                } else if let (Some((_, ae)), Some((_, ve))) = (arr_elem(&ta), vec_elem(&ea)) {
                    let _ = self.unify(&ve, &ae, span);
                    Some(Ty::reference(None, Mutability::Immutable, Ty::slice(ve)))
                } else {
                    None
                }
            };
            if let Some(slice_ty) = slice_coercion {
                self.source_bindings =
                    Self::merge_source_binding_snapshots(&[then_sources, else_sources]);
                self.linear_slots = Self::merge_linear_snapshots(&[then_linear, else_linear]);
                return slice_ty;
            }
            let _ = self.unify(&then_ty, &else_ty, span);
            self.source_bindings =
                Self::merge_source_binding_snapshots(&[then_sources, else_sources]);
            self.linear_slots = Self::merge_linear_snapshots(&[then_linear, else_linear]);
            if matches!(self.apply(&then_ty).kind, TyKind::Never) {
                else_ty
            } else {
                self.merge_future_effect_annotations(&then_ty, &else_ty)
            }
        } else {
            self.source_bindings =
                Self::merge_source_binding_snapshots(&[pre_branch_sources, then_sources]);
            self.linear_slots = Self::merge_linear_snapshots(&[pre_branch_linear, then_linear]);
            // if without else returns unit
            let _ = self.unify(&then_ty, &Ty::unit(), span);
            Ty::unit()
        }
    }

    /// Infer the type of a `match` / `if let` / `while let` scrutinee.
    /// In BuildLang (SPECIFICATION.md 7.7), `HashMap::get(k)` stays polymorphic
    /// for direct value reads (`let t = m.get(k); t.field`), while inside a
    /// pattern-matching scrutinee (`if let Some(v) = m.get(k)` or
    /// `match m.get(k) { Some(...) => ... }`) it is unambiguously `Option<&V>`.
    fn infer_scrutinee(&mut self, scrutinee: &ast::Expr) -> Ty {
        if let ExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } = &scrutinee.kind
        {
            if method.name.as_ref() == "get" && args.len() == 1 {
                let recv_ty = self.infer_expr(receiver);
                let _ = self.infer_expr(&args[0]);
                let applied_recv = self.apply(&recv_ty);
                let inner_recv = match &applied_recv.kind {
                    TyKind::Ref(_, _, inner) => self.apply(inner),
                    _ => applied_recv,
                };
                if let TyKind::Adt(def_id, substs) = &inner_recv.kind {
                    let is_map = (*def_id == DefId::DUMMY && substs.len() == 2)
                        || matches!(
                            super::ty::def_name(*def_id).as_deref(),
                            Some("HashMap" | "BTreeMap")
                        )
                        || self
                            .ctx
                            .lookup_type(*def_id)
                            .is_some_and(|td| matches!(td.name.as_ref(), "HashMap" | "BTreeMap"));
                    if is_map && substs.len() >= 2 {
                        let val_ref = Ty::reference(None, Mutability::Immutable, substs[1].clone());
                        if let Some(opt) = self.option_ty(val_ref) {
                            return opt;
                        }
                    }
                }
                return Ty::fresh_var();
            }
        }
        self.infer_expr(scrutinee)
    }

    fn infer_if_let(
        &mut self,
        pattern: &ast::Pattern,
        scrutinee: &ast::Expr,
        then_branch: &ast::Block,
        else_branch: Option<&ast::Expr>,
        span: Span,
    ) -> Ty {
        let scrutinee_ty = self.infer_scrutinee(scrutinee);
        let pre_branch_sources = self.source_bindings.clone();

        let pre_branch_linear = self.linear_slots.clone();
        self.check_pattern(pattern, &scrutinee_ty);
        self.source_bindings.push(BTreeMap::new());
        self.bind_pattern_call_sources(pattern, scrutinee);
        let then_ty = self.infer_block(then_branch);
        self.source_bindings.pop();
        let then_sources = self.source_bindings.clone();
        let then_linear = self.linear_slots.clone();

        if let Some(else_expr) = else_branch {
            self.source_bindings = pre_branch_sources.clone();
            self.linear_slots = pre_branch_linear.clone();
            let else_ty = self.infer_expr(else_expr);
            let else_sources = self.source_bindings.clone();
            let else_linear = self.linear_slots.clone();
            // Coerce `&Vec<T>` + `&[U; N]` (such as `&[]`) to `&[T]`.
            let slice_coercion = {
                let ta = self.apply(&then_ty);
                let ea = self.apply(&else_ty);
                let vec_elem = |t: &Ty| -> Option<(Mutability, Ty)> {
                    if let TyKind::Ref(_, m, inner) = &t.kind {
                        let inner_a = self.apply(inner);
                        if let TyKind::Adt(did, args) = &inner_a.kind {
                            if args.len() == 1
                                && (*did == DefId::DUMMY
                                    || self
                                        .ctx
                                        .lookup_type(*did)
                                        .is_some_and(|td| td.name.as_ref() == "Vec"))
                            {
                                return Some((*m, args[0].clone()));
                            }
                        }
                    }
                    None
                };
                let arr_elem = |t: &Ty| -> Option<(Mutability, Ty)> {
                    if let TyKind::Ref(_, m, inner) = &t.kind {
                        let inner_a = self.apply(inner);
                        if let TyKind::Array(elem, _) | TyKind::Slice(elem) = &inner_a.kind {
                            return Some((*m, (**elem).clone()));
                        }
                    }
                    None
                };
                if let (Some((_, ve)), Some((_, ae))) = (vec_elem(&ta), arr_elem(&ea)) {
                    let _ = self.unify(&ve, &ae, span);
                    Some(Ty::reference(None, Mutability::Immutable, Ty::slice(ve)))
                } else if let (Some((_, ae)), Some((_, ve))) = (arr_elem(&ta), vec_elem(&ea)) {
                    let _ = self.unify(&ve, &ae, span);
                    Some(Ty::reference(None, Mutability::Immutable, Ty::slice(ve)))
                } else {
                    None
                }
            };
            if let Some(slice_ty) = slice_coercion {
                self.source_bindings =
                    Self::merge_source_binding_snapshots(&[then_sources, else_sources]);
                self.linear_slots = Self::merge_linear_snapshots(&[then_linear, else_linear]);
                return slice_ty;
            }
            let _ = self.unify(&then_ty, &else_ty, span);
            self.source_bindings =
                Self::merge_source_binding_snapshots(&[then_sources, else_sources]);
            self.linear_slots = Self::merge_linear_snapshots(&[then_linear, else_linear]);
            if matches!(self.apply(&then_ty).kind, TyKind::Never) {
                else_ty
            } else {
                self.merge_future_effect_annotations(&then_ty, &else_ty)
            }
        } else {
            self.source_bindings =
                Self::merge_source_binding_snapshots(&[pre_branch_sources, then_sources]);
            self.linear_slots = Self::merge_linear_snapshots(&[pre_branch_linear, then_linear]);
            Ty::unit()
        }
    }

    fn infer_match(&mut self, scrutinee: &ast::Expr, arms: &[ast::MatchArm], span: Span) -> Ty {
        let scrutinee_ty = self.infer_scrutinee(scrutinee);
        let pre_match_sources = self.source_bindings.clone();
        let pre_match_linear = self.linear_slots.clone();
        let mut arm_source_snapshots = Vec::new();
        let mut arm_linear_snapshots: Vec<HashMap<String, LinearSlot>> = Vec::new();

        let mut result_ty = Ty::fresh_var();
        let mut all_arms_diverge = !arms.is_empty();

        for arm in arms {
            self.source_bindings = pre_match_sources.clone();
            self.linear_slots = pre_match_linear.clone();
            self.ctx.push_scope(ScopeKind::Block);

            // Type check pattern against scrutinee
            self.check_pattern(&arm.pattern, &scrutinee_ty);
            self.source_bindings.push(BTreeMap::new());
            self.bind_pattern_call_sources(&arm.pattern, scrutinee);

            // Type check guard if present
            if let Some(guard) = &arm.guard {
                let guard_ty = self.infer_expr(guard);
                let _ = self.unify(&guard_ty, &Ty::bool(), span);
            }

            // Infer body type. A diverging arm (`!`) adds nothing to the
            // match's type, so it is not unified: binding the result variable
            // to `!` would hide the other arms' type.
            let body_ty = self.infer_expr(&arm.body);
            if !matches!(self.apply(&body_ty).kind, TyKind::Never) {
                all_arms_diverge = false;
                let res_applied = self.apply(&result_ty);
                let body_applied = self.apply(&body_ty);
                // Unsized array-to-slice coercion across match arms:
                // `&[T; N]` and `&[T; M]` (with N != M) unify to `&[T]`.
                if let (TyKind::Ref(lt1, m1, inner1), TyKind::Ref(_, m2, inner2)) =
                    (&res_applied.kind, &body_applied.kind)
                {
                    if m1 == m2 {
                        if let (TyKind::Array(e1, len1), TyKind::Array(e2, len2)) =
                            (&inner1.kind, &inner2.kind)
                        {
                            if len1 != len2 {
                                let _ = self.unify(e1, e2, span);
                                result_ty =
                                    Ty::reference(lt1.clone(), *m1, Ty::slice(self.apply(e1)));
                            } else {
                                let _ = self.unify(&result_ty, &body_ty, span);
                            }
                        } else {
                            let _ = self.unify(&result_ty, &body_ty, span);
                        }
                    } else {
                        let _ = self.unify(&result_ty, &body_ty, span);
                    }
                } else {
                    let _ = self.unify(&result_ty, &body_ty, span);
                }
            }
            result_ty = self.merge_future_effect_annotations(&result_ty, &body_ty);

            self.source_bindings.pop();
            self.ctx.pop_scope();
            arm_source_snapshots.push(self.source_bindings.clone());
            arm_linear_snapshots.push(self.linear_slots.clone());
        }
        if all_arms_diverge {
            result_ty = Ty::never();
        }

        if arm_source_snapshots.is_empty() {
            self.source_bindings = pre_match_sources;
            self.linear_slots = pre_match_linear;
        } else {
            if arms.iter().any(|arm| arm.guard.is_some()) {
                arm_source_snapshots.push(pre_match_sources);
                arm_linear_snapshots.push(pre_match_linear.clone());
            }
            self.source_bindings = Self::merge_source_binding_snapshots(&arm_source_snapshots);
            self.linear_slots = Self::merge_linear_snapshots(&arm_linear_snapshots);
        }

        // Exhaustiveness checking: determine the enum type from either
        // the resolved scrutinee or the arm patterns, then verify all
        // variants are covered.
        let enum_info = self.resolve_enum_from_match(arms, &scrutinee_ty);
        if let Some(all_variants) = enum_info {
            let mut covered: Vec<String> = Vec::new();
            let mut has_wildcard = false;

            for arm in arms {
                let variants = extract_covered_variants(&arm.pattern);
                for v in &variants {
                    if v == "*" {
                        has_wildcard = true;
                    } else {
                        covered.push(v.clone());
                    }
                }
            }

            if !has_wildcard {
                let missing: Vec<String> = all_variants
                    .iter()
                    .filter(|v| !covered.contains(v))
                    .cloned()
                    .collect();

                if !missing.is_empty() {
                    self.error(
                        TypeError::NonExhaustiveMatch {
                            missing_variants: missing,
                        },
                        span,
                    );
                }
            }
        } else {
            // Scalar exhaustiveness. A `bool`, integer, or `char` scrutinee is
            // not an enum, so the variant check above never covers it. Without
            // an unguarded catch-all arm the C backend fell through to a
            // zero/garbage default at runtime (a silent wrong value), so reject
            // a provably non-exhaustive scalar match the way Rust does. The
            // check only fires when non-exhaustiveness is certain, so no valid
            // program is rejected.
            let resolved = self.apply(&scrutinee_ty);
            let has_catch_all = arms.iter().any(arm_is_unguarded_catch_all);
            match &resolved.kind {
                TyKind::Bool if !has_catch_all => {
                    let (mut covers_true, mut covers_false) = (false, false);
                    for arm in arms.iter().filter(|arm| arm.guard.is_none()) {
                        collect_bool_literals(&arm.pattern, &mut covers_true, &mut covers_false);
                    }
                    if !(covers_true && covers_false) {
                        let mut missing = Vec::new();
                        if !covers_true {
                            missing.push("true".to_string());
                        }
                        if !covers_false {
                            missing.push("false".to_string());
                        }
                        self.error(
                            TypeError::NonExhaustiveMatch {
                                missing_variants: missing,
                            },
                            span,
                        );
                    }
                }
                TyKind::Int(_)
                | TyKind::Char
                | TyKind::Infer(InferTy {
                    kind: InferKind::Int,
                    ..
                }) if !has_catch_all => {
                    // Finitely many literal arms can never cover a whole integer
                    // or char type. An integer inference variable (a literal
                    // scrutinee not yet defaulted to a concrete width) only ever
                    // resolves to some integer type, so it is discrete too. Skip
                    // when any arm uses a range, since range coverage is not
                    // computed here and could be exhaustive.
                    if !arms.iter().any(|arm| pattern_uses_range(&arm.pattern)) {
                        self.error(TypeError::NonExhaustivePatterns, span);
                    }
                }
                _ => {}
            }
        }

        result_ty
    }

    /// Resolve the enum type from match arm patterns.
    /// When the scrutinee is an unresolved type variable, we extract the enum
    /// name from the first variant pattern (e.g., `Color::Red` tells us the
    /// enum is `Color`) and look it up in the type context.
    fn resolve_enum_from_match(
        &self,
        arms: &[ast::MatchArm],
        scrutinee_ty: &Ty,
    ) -> Option<Vec<String>> {
        // First try: resolved scrutinee type
        let resolved = self.apply(scrutinee_ty);
        if let TyKind::Adt(def_id, _) = &resolved.kind {
            if let Some(type_def) = self.ctx.lookup_type(*def_id) {
                if let TypeDefKind::Enum(enum_def) = &type_def.kind {
                    return Some(
                        enum_def
                            .variants
                            .iter()
                            .map(|v| v.name.to_string())
                            .collect(),
                    );
                }
            }
        }

        // Second try: extract enum name from the pattern paths
        for arm in arms {
            if let Some(enum_name) = extract_enum_name_from_pattern(&arm.pattern) {
                if let Some(type_def) = self.ctx.lookup_type_by_name(&enum_name) {
                    if let TypeDefKind::Enum(enum_def) = &type_def.kind {
                        return Some(
                            enum_def
                                .variants
                                .iter()
                                .map(|v| v.name.to_string())
                                .collect(),
                        );
                    }
                }
            }
        }

        None
    }

    fn infer_loop(&mut self, body: &ast::Block, label: Option<&ast::Ident>) -> Ty {
        let pre_loop_scope_count = self.source_bindings.len();
        self.loop_break_source_frames
            .push(BreakSourceFrame::new(pre_loop_scope_count));

        self.push_loop_label(label);
        self.loop_break_type_frames
            .push((label.map(|l| l.as_str().to_string()), Vec::new()));
        self.push_scope(ScopeKind::Loop);
        let _ = self.infer_block(body);
        self.pop_scope();
        let breaks = self
            .loop_break_type_frames
            .pop()
            .map(|(_, bs)| bs)
            .unwrap_or_default();
        self.pop_loop_label();
        let body_exit_sources = self.source_bindings.clone();

        let break_source_snapshots = self
            .loop_break_source_frames
            .pop()
            .map(|frame| frame.snapshots)
            .unwrap_or_default();

        if break_source_snapshots.is_empty() {
            self.source_bindings = body_exit_sources;
        } else {
            self.source_bindings = Self::merge_source_binding_snapshots(&break_source_snapshots);
        }

        // A `loop` diverges (`!`) only when no `break` targets it. A plain
        // `break;` exits with `()`; `break value;` exits with `value`'s type.
        if breaks.is_empty() {
            Ty::never()
        } else {
            let mut loop_ty: Option<Ty> = None;
            for b in breaks {
                let bty = b.unwrap_or_else(Ty::unit);
                if let Some(ref existing) = loop_ty {
                    let _ = self.unify(existing, &bty, body.span);
                } else {
                    loop_ty = Some(bty);
                }
            }
            loop_ty.unwrap_or_else(Ty::unit)
        }
    }

    fn infer_while(
        &mut self,
        condition: &ast::Expr,
        body: &ast::Block,
        label: Option<&ast::Ident>,
    ) -> Ty {
        // The condition is re-evaluated every iteration, so consuming an outer
        // linear value there is a potential repeat-consume: treat it as in-loop.
        self.loop_depth += 1;
        let cond_ty = self.infer_expr(condition);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        let _ = self.unify(&cond_ty, &Ty::bool(), condition.span);
        let pre_loop_sources = self.source_bindings.clone();

        self.push_loop_label(label);
        self.loop_break_type_frames
            .push((label.map(|l| l.as_str().to_string()), Vec::new()));
        self.push_scope(ScopeKind::Loop);
        let _ = self.infer_block(body);
        self.pop_scope();
        let _ = self.loop_break_type_frames.pop();
        self.pop_loop_label();
        let body_exit_sources = self.source_bindings.clone();

        self.source_bindings =
            Self::merge_source_binding_snapshots(&[pre_loop_sources, body_exit_sources]);

        Ty::unit()
    }

    fn infer_for(
        &mut self,
        pattern: &ast::Pattern,
        iter: &ast::Expr,
        body: &ast::Block,
        label: Option<&ast::Ident>,
        _span: Span,
    ) -> Ty {
        let item_ty = if let ExprKind::Range { start, end, .. } = &iter.kind {
            match (start.as_deref(), end.as_deref()) {
                (Some(s), Some(e)) => {
                    let st = self.infer_expr(s);
                    let et = self.infer_expr(e);
                    let _ = self.unify(&st, &et, _span);
                    self.apply(&st)
                }
                (Some(s), None) => {
                    let st = self.infer_expr(s);
                    self.apply(&st)
                }
                (None, Some(e)) => {
                    let et = self.infer_expr(e);
                    self.apply(&et)
                }
                (None, None) => Ty::fresh_var(),
            }
        } else {
            let iter_ty = self.infer_expr(iter);
            let iter_ty = self.apply(&iter_ty);
            self.resolve_iterator_item(&iter_ty)
        };
        let pre_loop_sources = self.source_bindings.clone();

        self.push_loop_label(label);
        self.loop_break_type_frames
            .push((label.map(|l| l.as_str().to_string()), Vec::new()));
        self.push_scope(ScopeKind::Loop);
        self.check_pattern(pattern, &item_ty);
        let _ = self.infer_block(body);
        self.pop_scope();
        let _ = self.loop_break_type_frames.pop();
        self.pop_loop_label();
        let body_exit_sources = self.source_bindings.clone();

        self.source_bindings =
            Self::merge_source_binding_snapshots(&[pre_loop_sources, body_exit_sources]);

        Ty::unit()
    }

    fn infer_while_let(
        &mut self,
        pattern: &ast::Pattern,
        expr: &ast::Expr,
        body: &ast::Block,
        label: Option<&ast::Ident>,
    ) -> Ty {
        // The scrutinee is re-evaluated every iteration, so consuming an outer
        // linear value there is a potential repeat-consume: treat it as in-loop.
        self.loop_depth += 1;
        let expr_ty = self.infer_scrutinee(expr);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        let pre_loop_sources = self.source_bindings.clone();

        self.push_loop_label(label);
        self.loop_break_type_frames
            .push((label.map(|l| l.as_str().to_string()), Vec::new()));
        self.push_scope(ScopeKind::Loop);
        self.check_pattern(pattern, &expr_ty);
        self.bind_pattern_call_sources(pattern, expr);
        let _ = self.infer_block(body);
        self.pop_scope();
        let _ = self.loop_break_type_frames.pop();
        self.pop_loop_label();
        let body_exit_sources = self.source_bindings.clone();

        self.source_bindings =
            Self::merge_source_binding_snapshots(&[pre_loop_sources, body_exit_sources]);

        Ty::unit()
    }

    // =========================================================================
    // BLOCK INFERENCE
    // =========================================================================

    pub fn infer_block(&mut self, block: &ast::Block) -> Ty {
        self.push_scope(ScopeKind::Block);
        self.borrow_state.push_scope();

        let mut result_ty = Ty::unit();
        let mut diverges = false;

        for (i, stmt) in block.stmts.iter().enumerate() {
            // NLL: before processing each statement, release borrows whose
            // binding variables have no further uses in remaining statements.
            let remaining = &block.stmts[i + 1..];
            self.release_dead_borrows(remaining);

            let (stmt_ty, stmt_expr_diverges) = match &stmt.kind {
                ast::StmtKind::Semi(expr) => {
                    let e_ty = self.infer_expr(expr);
                    let div = matches!(self.apply(&e_ty).kind, TyKind::Never);
                    (Ty::unit(), div)
                }
                _ => {
                    let t = self.infer_stmt(stmt);
                    let div = matches!(self.apply(&t).kind, TyKind::Never);
                    (t, div)
                }
            };
            result_ty = stmt_ty;
            if stmt_expr_diverges || stmt_diverges(stmt) {
                diverges = true;
            }
        }
        // A block that runs `return`, `break`, `continue` or `panic!` as a
        // statement never produces a value, so it has type `!` and unifies
        // with any other arm. Typing it `()` made `let x = match .. { Ok(v)
        // => v, Err(_) => { ..; return; } }` give `x` the type `()` whenever
        // the arms were checked before `v`'s type was known (#99).
        if diverges {
            result_ty = Ty::never();
        }

        let dying_borrows = self.borrow_state.pop_scope();

        // Check for dangling references: if a dying borrow's binding
        // is still alive in an outer scope, the reference outlives its source.
        for borrow in &dying_borrows {
            if let Some(ref binding_name) = borrow.binding {
                // Check if the binding variable exists in an outer scope
                // (it was declared before this block and will outlive it)
                if self.ctx.lookup_var(binding_name).is_some() {
                    // The binding survives but the borrowed variable dies
                    // → dangling reference
                    self.error(
                        TypeError::ReferenceEscapesScope {
                            variable: borrow.variable.to_string(),
                        },
                        block.span,
                    );
                }
            }
        }

        self.pop_scope();
        result_ty
    }

    /// Release borrows whose binding variables are not referenced in any
    /// of the remaining statements. This implements simplified Non-Lexical
    /// Lifetimes: a borrow dies at its last use, not at scope end.
    ///
    /// Only considers borrows with a named binding (e.g., `let r = &x` where
    /// binding="r"). Temporary borrows (function arguments) have no binding
    /// and are never tracked past their creation.
    fn release_dead_borrows(&mut self, remaining_stmts: &[ast::Stmt]) {
        // Collect (index, binding_name) for borrows that have named bindings
        let entries: Vec<(usize, Arc<str>)> = self
            .borrow_state
            .borrows
            .iter()
            .enumerate()
            .filter_map(|(i, b)| b.binding.as_ref().map(|name| (i, name.clone())))
            .collect();

        let mut to_remove = Vec::new();
        for (idx, binding_name) in &entries {
            // A borrow is dead if the binding variable (e.g., `r`) is not
            // referenced in any remaining statement
            let is_used = remaining_stmts
                .iter()
                .any(|s| stmt_mentions_var(s, binding_name));
            if !is_used {
                to_remove.push(*idx);
            }
        }

        // Remove in reverse order to preserve indices
        for idx in to_remove.into_iter().rev() {
            if idx < self.borrow_state.borrows.len() {
                self.borrow_state.borrows.remove(idx);
            }
        }
    }

    fn infer_stmt(&mut self, stmt: &ast::Stmt) -> Ty {
        match &stmt.kind {
            ast::StmtKind::Local(local) => {
                self.infer_local(local);
                Ty::unit()
            }
            ast::StmtKind::Expr(expr) => self.infer_expr(expr),
            ast::StmtKind::Semi(expr) => {
                let _ = self.infer_expr(expr);
                Ty::unit()
            }
            ast::StmtKind::Item(item) => {
                // Nested items (functions, structs, etc.) - register in local scope
                match &item.kind {
                    ast::ItemKind::Function(f) => {
                        // Register nested function as a local variable
                        let param_tys: Vec<Ty> = f
                            .sig
                            .params
                            .iter()
                            .map(|p| self.lower_type(&p.ty))
                            .collect();
                        let ret_ty = f
                            .sig
                            .return_ty
                            .as_ref()
                            .map(|t| self.lower_type(t))
                            .unwrap_or(Ty::unit());
                        let fn_ty = Ty::function(param_tys, ret_ty);
                        self.ctx.define_var(f.name.name.clone(), fn_ty);
                    }
                    ast::ItemKind::Const(c) => {
                        // Register local const as a variable
                        let ty = self.lower_type(&c.ty);
                        if let Some(value) = &c.value {
                            let _ = self.infer_expr(value);
                        }
                        self.ctx.define_var(c.name.name.clone(), ty);
                    }
                    ast::ItemKind::Static(s) => {
                        // Register local static as a variable
                        let ty = self.lower_type(&s.ty);
                        if let Some(value) = &s.value {
                            let _ = self.infer_expr(value);
                        }
                        self.ctx.define_var(s.name.name.clone(), ty);
                    }
                    ast::ItemKind::Use(use_def) => {
                        fn bind_local_use_tree(
                            ctx: &mut TypeContext,
                            tree: &ast::UseTree,
                            prefix: &[Arc<str>],
                        ) {
                            match &tree.kind {
                                ast::UseTreeKind::Simple { path, rename } => {
                                    let mut segs: Vec<Arc<str>> = prefix.to_vec();
                                    segs.extend(path.segments.iter().map(|s| s.ident.name.clone()));
                                    let Some(item) = segs.last() else {
                                        return;
                                    };
                                    if item.as_ref() == "self" {
                                        return;
                                    }
                                    let local_name = rename
                                        .as_ref()
                                        .map(|r| r.name.clone())
                                        .unwrap_or_else(|| item.clone());
                                    if let Some(root) = segs.first() {
                                        if let Some(ty) =
                                            ctx.lookup_module_binding(root.as_ref(), item.as_ref())
                                        {
                                            ctx.define_var(local_name, ty);
                                            return;
                                        }
                                    }
                                    if ctx.lookup_var(&local_name).is_none() {
                                        ctx.define_var(local_name, Ty::fresh_var());
                                    }
                                }
                                ast::UseTreeKind::Nested { path, trees } => {
                                    let mut next: Vec<Arc<str>> = prefix.to_vec();
                                    next.extend(path.segments.iter().map(|s| s.ident.name.clone()));
                                    for sub in trees {
                                        bind_local_use_tree(ctx, sub, &next);
                                    }
                                }
                                ast::UseTreeKind::Glob(_) => {}
                            }
                        }
                        bind_local_use_tree(self.ctx, &use_def.tree, &[]);
                    }
                    _ => {}
                }
                Ty::unit()
            }
            ast::StmtKind::Empty => Ty::unit(),
            ast::StmtKind::Macro {
                path,
                tokens,
                is_semi,
            } => {
                // Macro invocations as statements
                // For well-known macros, we can infer their result type
                // For unknown macros, we use unit if semicolon-terminated,
                // otherwise a fresh type variable

                let macro_name = path.segments.last().map(|s| s.ident.as_str()).unwrap_or("");
                self.record_macro_capability(macro_name);
                self.record_macro_token_capabilities(tokens);

                match macro_name {
                    // Diagnostic macros always return unit
                    "println" | "print" | "eprintln" | "eprint" | "dbg" | "debug" | "log"
                    | "trace" | "warn" | "error" | "assert" | "assert_eq" | "assert_ne"
                    | "debug_assert" | "debug_assert_eq" | "debug_assert_ne" => Ty::unit(),

                    // Panic/unreachable return never type
                    "panic" | "unreachable" | "unimplemented" | "todo" => Ty::never(),

                    // Format macros return String
                    "format" | "format_args" => Ty::string(),

                    // Vec macro returns Vec<T> with fresh type var
                    "vec" => {
                        let elem_ty = Ty::fresh_var();
                        Ty::vec(elem_ty)
                    }

                    // Other macros - type depends on semicolon
                    _ => {
                        if *is_semi {
                            // Semicolon-terminated statement - result is discarded
                            Ty::unit()
                        } else {
                            // No semicolon - macro result is the block value
                            Ty::fresh_var()
                        }
                    }
                }
            }
        }
    }

    fn infer_local(&mut self, local: &ast::Local) {
        let ty = if let Some(ty_ast) = &local.ty {
            self.lower_type(ty_ast)
        } else {
            Ty::fresh_var()
        };
        if local.ty.is_none() && matches!(local.pattern.kind, ast::PatternKind::Ident { .. }) {
            self.unannotated_lets.push((local.pattern.span, ty.clone()));
        }

        if let Some(init) = &local.init {
            let error_count = self.errors.len();
            // let-else (`let PAT = expr else { ... }`) parses, but its diverge
            // block is neither type-checked nor lowered: codegen would silently
            // DISCARD the else path (a silent miscompile). Reject loudly until
            // the construct is supported end-to-end.
            if init.diverge.is_some() {
                self.error(
                    TypeError::UnsupportedConstruct {
                        construct: "let-else".to_string(),
                        detail: "the `else { ... }` block is parsed but not yet \
                                 type-checked or lowered; it would be silently \
                                 discarded at codegen. Use `match` or `if let` \
                                 instead"
                            .to_string(),
                    },
                    local.span,
                );
            }
            let init_ty = self.infer_expr(&init.expr);
            let _ = self.unify(&ty, &init_ty, local.span);
            if self.errors.len() == error_count {
                let applied_ty = self.apply(&ty);
                self.check_const_integer_expr(&init.expr, &applied_ty, init.expr.span);
            }

            // Borrow check: if binding a reference, track the borrow
            let var_name = match &local.pattern.kind {
                ast::PatternKind::Ident { name, .. } => Some(name.name.as_ref().to_string()),
                _ => None,
            };
            if let Some(ref name) = var_name {
                self.check_borrow_at_binding(name, &init.expr, &ty, local.span);
            }
            self.bind_pattern_call_sources(&local.pattern, &init.expr);
        }

        // Bind pattern variables
        self.bind_pattern(&local.pattern, &self.apply(&ty));
        // A `let` without `mut` and with a value cannot be assigned again;
        // one without a value may be assigned once later (deferred init).
        if let ast::PatternKind::Ident {
            name, mutability, ..
        } = &local.pattern.kind
        {
            let fixed = local.init.is_some() && matches!(mutability, ast::Mutability::Immutable);
            self.ctx.set_var_immutable(name.name.as_ref(), fixed);
        }
    }

    // =========================================================================
    // JUMP INFERENCE
    // =========================================================================

    fn infer_return(&mut self, value: Option<&ast::Expr>, span: Span) -> Ty {
        if !self.ctx.in_function() {
            self.error(TypeError::ReturnOutsideFunction, span);
            return Ty::never();
        }

        let value_ty = if let Some(expr) = value {
            let ty = self.infer_expr(expr);

            // Borrow check: if returning a reference, verify it doesn't
            // point to a local variable (which would be destroyed on return).
            if let Some(return_expr) = value {
                self.check_return_reference(return_expr, &ty, span);
            }

            ty
        } else {
            Ty::unit()
        };

        if let Some(expected) = self.return_ty.clone() {
            let _ = self.unify(&value_ty, &expected, span);
        }

        self.has_return = true;
        Ty::never()
    }

    /// Check that a returned reference doesn't point to a local variable.
    fn check_return_reference(&mut self, expr: &ast::Expr, ty: &Ty, span: Span) {
        let resolved = self.apply(ty);
        if !matches!(&resolved.kind, TyKind::Ref(_, _, _)) {
            return; // Not returning a reference - nothing to check
        }

        // If the expression is &local_var, that's always a bug
        match &expr.kind {
            ExprKind::Ref { expr: inner, .. } => {
                if let ExprKind::Ident(ident) = &inner.kind {
                    self.error(
                        TypeError::ReferenceEscapesScope {
                            variable: ident.name.to_string(),
                        },
                        span,
                    );
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Ref | UnaryOp::RefMut,
                expr: inner,
            } => {
                if let ExprKind::Ident(ident) = &inner.kind {
                    self.error(
                        TypeError::ReferenceEscapesScope {
                            variable: ident.name.to_string(),
                        },
                        span,
                    );
                }
            }
            _ => {}
        }
    }

    /// Enter a loop for label tracking; `None` for an unlabeled loop.
    fn push_loop_label(&mut self, label: Option<&ast::Ident>) {
        self.loop_label_stack
            .push(label.map(|l| l.as_str().to_string()));
    }

    /// Leave a loop, dropping its label entry.
    fn pop_loop_label(&mut self) {
        self.loop_label_stack.pop();
    }

    /// Whether a loop label is in scope. Used to reject `break 'x` / `continue 'x`
    /// against a label that names no enclosing loop.
    fn loop_label_in_scope(&self, name: &str) -> bool {
        self.loop_label_stack
            .iter()
            .any(|lbl| lbl.as_deref() == Some(name))
    }

    fn infer_break(
        &mut self,
        value: Option<&ast::Expr>,
        label: Option<&ast::Ident>,
        span: Span,
    ) -> Ty {
        if !self.ctx.in_loop() {
            self.error(TypeError::BreakOutsideLoop, span);
        } else if let Some(l) = label {
            if !self.loop_label_in_scope(l.as_str()) {
                self.error(
                    TypeError::UndefinedLoopLabel {
                        label: l.as_str().to_string(),
                    },
                    span,
                );
            }
        }

        let break_val_ty = value.map(|expr| self.infer_expr(expr));

        if self.ctx.in_loop() {
            self.record_loop_break_source_snapshot();
            if let Some(lbl) = label {
                let target_name = lbl.as_str();
                if let Some((_, breaks)) = self
                    .loop_break_type_frames
                    .iter_mut()
                    .rev()
                    .find(|(fl, _)| fl.as_deref() == Some(target_name))
                {
                    breaks.push(break_val_ty);
                }
            } else if let Some((_, breaks)) = self.loop_break_type_frames.last_mut() {
                breaks.push(break_val_ty);
            }
        }

        Ty::never()
    }

    fn infer_continue(&mut self, label: Option<&ast::Ident>, span: Span) -> Ty {
        if !self.ctx.in_loop() {
            self.error(TypeError::ContinueOutsideLoop, span);
        } else if let Some(l) = label {
            if !self.loop_label_in_scope(l.as_str()) {
                self.error(
                    TypeError::UndefinedLoopLabel {
                        label: l.as_str().to_string(),
                    },
                    span,
                );
            }
        }
        Ty::never()
    }

    // =========================================================================
    // CLOSURE INFERENCE
    // =========================================================================

    fn infer_closure(
        &mut self,
        params: &[ast::ClosureParam],
        return_type: Option<&ast::Type>,
        body: &ast::Expr,
        _span: Span,
    ) -> Ty {
        // Snapshot outer linear locals that are still Live, before binding the
        // closure's own params, so we can detect a capture-consume: a closure
        // may be invoked many times, so consuming a captured linear is unsound.
        let pre_linear_live: Vec<String> = self
            .linear_slots
            .iter()
            .filter(|(_, s)| s.status == LinearStatus::Live)
            .map(|(k, _)| k.clone())
            .collect();

        self.push_scope(ScopeKind::Function);

        let param_tys: Vec<Ty> = params
            .iter()
            .map(|p| {
                let ty = if let Some(ty_ast) = &p.ty {
                    self.lower_type(ty_ast)
                } else {
                    Ty::fresh_var()
                };
                self.bind_pattern(&p.pattern, &ty);
                ty
            })
            .collect();

        let expected_ret = return_type.map(|t| self.lower_type(t));
        let old_return_ty = self.return_ty.take();
        self.return_ty = expected_ret.clone();

        let outer_effects = self.current_effects.clone();
        let outer_capability_sources = self.capability_sources.clone();
        let outer_propagated_effect_sources = self.propagated_effect_sources.clone();
        self.current_effects = super::effects::EffectRow::empty();
        self.capability_sources = BTreeMap::new();
        self.propagated_effect_sources = BTreeMap::new();

        let body_ty = self.infer_expr(body);
        let closure_effects = self.current_effects.clone();

        // No-cloning: if the closure body consumed any outer linear local that
        // was Live before, that is a captured consume -> reject (the closure may
        // be called more than once, duplicating the consume).
        for name in &pre_linear_live {
            if matches!(
                self.linear_slots.get(name),
                Some(s) if s.status == LinearStatus::Consumed
            ) {
                self.error(
                    TypeError::LinearInUnsupportedPosition {
                        context: format!("a closure (it captures and consumes linear `{name}`)"),
                    },
                    body.span,
                );
            }
        }

        if let Some(expected) = &expected_ret {
            let _ = self.unify(&body_ty, expected, body.span);
        }

        self.current_effects = outer_effects;
        self.capability_sources = outer_capability_sources;
        self.propagated_effect_sources = outer_propagated_effect_sources;
        self.return_ty = old_return_ty;
        self.pop_scope();

        Ty::function_with_effects(param_tys, self.apply(&body_ty), closure_effects)
    }

    // =========================================================================
    // TYPE OPERATIONS
    // =========================================================================

    fn infer_cast(&mut self, expr: &ast::Expr, ty: &ast::Type, span: Span) -> Ty {
        let expr_ty = self.infer_expr(expr);
        let target_ty = self.lower_type(ty);
        let expr_ty = self.apply(&expr_ty);
        let target_ty = self.apply(&target_ty);

        if matches!(
            (&target_ty.kind, &expr_ty.kind),
            (TyKind::Fn(_), TyKind::Fn(_))
        ) {
            let _ = self.unify(&target_ty, &expr_ty, span);
        }

        // A `str` is a pointer, a length and a capacity, and its bytes need not
        // end in NUL, so no cast turns it into a C pointer or a number. Before
        // 1.11.0 `"2.5" as *const u8` passed check and failed in the C compiler.
        let is_str = |t: &Ty| match &t.kind {
            TyKind::Str => true,
            TyKind::Ref(_, _, inner) => matches!(inner.kind, TyKind::Str),
            _ => false,
        };
        if is_str(&expr_ty)
            && matches!(
                target_ty.kind,
                TyKind::Ptr(..) | TyKind::Int(_) | TyKind::Float(_)
            )
        {
            self.error(
                TypeError::UnsupportedConstruct {
                    construct: "a cast from `str` to a pointer or a number".to_string(),
                    detail: "a `str` has no C layout and need not end in NUL; to hand text to C, \
                             copy its bytes into a buffer from `malloc` and add the 0 byte"
                        .to_string(),
                },
                span,
            );
            return Ty::error();
        }

        target_ty
    }

    fn infer_ref(&mut self, mutability: ast::Mutability, expr: &ast::Expr) -> Ty {
        // A reference borrows its operand: it must not consume a linear value.
        self.borrow_depth += 1;
        let inner_ty = self.infer_expr(expr);
        self.borrow_depth = self.borrow_depth.saturating_sub(1);
        // Borrow checking happens at the let-binding site (infer_local),
        // not here. Temporary references (&x passed directly to a function)
        // are consumed immediately and don't need tracking.
        let mut_ = match mutability {
            ast::Mutability::Mutable => Mutability::Mutable,
            ast::Mutability::Immutable => Mutability::Immutable,
        };
        Ty::reference(None, mut_, inner_ty)
    }

    /// Check borrow rules when a reference is stored in a let binding.
    /// Called from infer_local when the initializer produces a reference type.
    fn check_borrow_at_binding(
        &mut self,
        var_name: &str,
        init_expr: &ast::Expr,
        ty: &Ty,
        span: crate::lexer::Span,
    ) {
        let resolved = self.apply(ty);
        let is_ref = matches!(&resolved.kind, TyKind::Ref(_, _, _));
        if !is_ref {
            return;
        }

        let is_mut = matches!(&resolved.kind, TyKind::Ref(_, Mutability::Mutable, _));

        // Extract borrowed variable names from the initializer.
        // Case 1: Direct reference - let r = &x;
        // Case 2: Function call returning reference - let r = pick(&x, &y);
        let borrowed_vars: Vec<String> = match &init_expr.kind {
            ExprKind::Ref { expr: inner, .. } => {
                if let ExprKind::Ident(ident) = &inner.kind {
                    vec![ident.name.as_ref().to_string()]
                } else {
                    vec![]
                }
            }
            ExprKind::Call { func, args } => {
                // Interprocedural: resolve the callee to check for lifetime params.
                let func_ty = self.infer_expr(func);
                let func_ty = self.apply(&func_ty);
                if let TyKind::Fn(ref fn_ty) = &func_ty.kind {
                    if !fn_ty.lifetime_params.is_empty() {
                        // Lifetime-guided: only borrow from args whose param
                        // lifetime matches the return type's lifetime.
                        let ret_lt_name = if let TyKind::Ref(Some(ref lt), _, _) = &fn_ty.ret.kind {
                            Some(lt.name.clone())
                        } else {
                            None
                        };
                        fn_ty
                            .params
                            .iter()
                            .zip(args.iter())
                            .filter_map(|(param_ty, arg)| {
                                if let TyKind::Ref(Some(ref param_lt), _, _) = &param_ty.kind {
                                    let matches = ret_lt_name
                                        .as_ref()
                                        .map(|n| param_lt.name == *n)
                                        .unwrap_or(true);
                                    if matches {
                                        if let ExprKind::Ref { expr: inner, .. } = &arg.kind {
                                            if let ExprKind::Ident(ident) = &inner.kind {
                                                return Some(ident.name.as_ref().to_string());
                                            }
                                        }
                                    }
                                }
                                None
                            })
                            .collect()
                    } else {
                        // No lifetime params: apply elision rules
                        let ref_param_indices: Vec<usize> = fn_ty
                            .params
                            .iter()
                            .enumerate()
                            .filter(|(_, p)| matches!(&p.kind, TyKind::Ref(_, _, _)))
                            .map(|(i, _)| i)
                            .collect();

                        if ref_param_indices.len() == 1 {
                            // Single ref param → only that arg is a borrow source
                            let idx = ref_param_indices[0];
                            args.get(idx)
                                .and_then(|arg| {
                                    if let ExprKind::Ref { expr: inner, .. } = &arg.kind {
                                        if let ExprKind::Ident(ident) = &inner.kind {
                                            return Some(ident.name.as_ref().to_string());
                                        }
                                    }
                                    None
                                })
                                .into_iter()
                                .collect()
                        } else {
                            // Multiple ref params: conservative fallback
                            args.iter()
                                .filter_map(|arg| {
                                    if let ExprKind::Ref { expr: inner, .. } = &arg.kind {
                                        if let ExprKind::Ident(ident) = &inner.kind {
                                            return Some(ident.name.as_ref().to_string());
                                        }
                                    }
                                    None
                                })
                                .collect()
                        }
                    }
                } else {
                    // Not a known function type: heuristic fallback
                    args.iter()
                        .filter_map(|arg| {
                            if let ExprKind::Ref { expr: inner, .. } = &arg.kind {
                                if let ExprKind::Ident(ident) = &inner.kind {
                                    return Some(ident.name.as_ref().to_string());
                                }
                            }
                            None
                        })
                        .collect()
                }
            }
            ExprKind::MethodCall { args, .. } => {
                // Method calls: use heuristic for now (lifetime-aware method
                // resolution is deferred to Phase 2).
                args.iter()
                    .filter_map(|arg| {
                        if let ExprKind::Ref { expr: inner, .. } = &arg.kind {
                            if let ExprKind::Ident(ident) = &inner.kind {
                                return Some(ident.name.as_ref().to_string());
                            }
                        }
                        None
                    })
                    .collect()
            }
            _ => vec![],
        };

        for source_var in &borrowed_vars {
            if is_mut {
                if self.borrow_state.has_any_borrow(source_var) {
                    self.error(
                        TypeError::DoubleMutableBorrow {
                            variable: source_var.clone(),
                        },
                        span,
                    );
                }
            } else {
                if self.borrow_state.has_mut_borrow(source_var) {
                    self.error(
                        TypeError::AlreadyBorrowed {
                            variable: source_var.clone(),
                        },
                        span,
                    );
                }
            }
            self.borrow_state.add_borrow(
                Arc::from(source_var.as_str()),
                Some(Arc::from(var_name)),
                is_mut,
            );
        }
    }

    fn infer_deref(&mut self, expr: &ast::Expr, span: Span) -> Ty {
        let expr_ty = self.infer_expr(expr);
        let expr_ty = self.apply(&expr_ty);

        let result = match &expr_ty.kind {
            TyKind::Ref(_, _, inner) | TyKind::Ptr(_, inner) => (**inner).clone(),
            // Inference variables - allow deref, return fresh var
            TyKind::Var(_) | TyKind::Infer(_) => Ty::fresh_var(),
            TyKind::Error => Ty::error(),
            // Primitives: deref is an error (not a reference type).
            // Pattern-bound variables from &self should use auto-deref, not *.
            TyKind::Int(_) | TyKind::Float(_) | TyKind::Bool | TyKind::Char => {
                self.error(TypeError::NotDereferenceable { ty: expr_ty }, span);
                Ty::error()
            }
            _ => {
                self.error(TypeError::NotDereferenceable { ty: expr_ty }, span);
                Ty::error()
            }
        };
        // No-cloning: moving a linear value out of a reference clones it.
        if self.borrow_depth == 0 {
            self.reject_linear_escape(&result, span, "a value moved out of a reference");
        }
        result
    }

    // =========================================================================
    // OTHER INFERENCE
    // =========================================================================

    fn infer_range(
        &mut self,
        start: Option<&ast::Expr>,
        end: Option<&ast::Expr>,
        inclusive: bool,
        span: Span,
    ) -> Ty {
        let elem_ty = match (start, end) {
            (Some(start), Some(end)) => {
                let start_ty = self.infer_expr(start);
                let end_ty = self.infer_expr(end);
                let _ = self.unify(&start_ty, &end_ty, span);
                self.apply(&start_ty)
            }
            (Some(start), None) => self.infer_expr(start),
            (None, Some(end)) => self.infer_expr(end),
            (None, None) => Ty::fresh_var(),
        };

        // Return Range<T> or RangeInclusive<T> type
        self.make_range_type(self.apply(&elem_ty), inclusive)
    }

    fn infer_try(&mut self, expr: &ast::Expr, _span: Span) -> Ty {
        let expr_ty = self.infer_expr(expr);
        let expr_ty = self.apply(&expr_ty);

        // Resolve Try trait to get the Output type (e.g., T from Result<T, E> or Option<T>)
        if let Some(output_ty) = self.resolve_try_output(&expr_ty) {
            output_ty
        } else {
            self.error(TypeError::NotTryable { ty: expr_ty }, expr.span);
            Ty::error()
        }
    }

    fn infer_await(&mut self, expr: &ast::Expr, _span: Span) -> Ty {
        let await_sources = self.call_sources(expr);
        let expr_ty = self.infer_expr(expr);
        let expr_ty = self.apply(&expr_ty);
        let future_effects = Self::future_effect_row(&expr_ty);
        let future_sources = Self::future_effect_source_annotations(&expr_ty);

        if !future_effects.is_empty() {
            self.current_effects = self.current_effects.merge(&future_effects);
            for source in &await_sources {
                for effect in &future_effects.effects {
                    if super::capabilities::is_capability_effect(effect.name.as_ref()) {
                        self.record_propagated_effect_source(effect.name.as_ref(), source);
                        if let Some(latent_sources) = future_sources.get(effect.name.as_ref()) {
                            for latent_source in latent_sources {
                                self.record_propagated_effect_source(
                                    effect.name.as_ref(),
                                    &format!("{source} <- {latent_source}"),
                                );
                            }
                        }
                    }
                }
            }
        }

        // Resolve Future trait to get Output type
        if let Some(output_ty) = self.resolve_future_output(&expr_ty) {
            output_ty
        } else {
            self.error(TypeError::NotAwaitable { ty: expr_ty }, expr.span);
            Ty::error()
        }
    }

    fn infer_struct(
        &mut self,
        path: &ast::Path,
        fields: &[ast::FieldExpr],
        rest: Option<&ast::Expr>,
        span: Span,
    ) -> Ty {
        // Look up struct definition by path
        let struct_name = path.last_ident().map(|i| i.name.as_ref()).unwrap_or("");

        // Extract struct (or enum struct-variant) info before mutable borrows to avoid borrow conflicts
        let struct_info = if path.segments.len() >= 2 {
            let enum_seg = path.segments[path.segments.len() - 2].ident.name.as_ref();
            let parent_td = if enum_seg == "Self" {
                self.ctx.get_self_ty().and_then(|st| match &st.kind {
                    TyKind::Adt(def_id, _) => self.ctx.lookup_type(*def_id),
                    _ => None,
                })
            } else {
                self.ctx.lookup_type_by_name(enum_seg)
            };
            parent_td.and_then(|type_def| {
                if let TypeDefKind::Enum(enum_def) = &type_def.kind {
                    enum_def
                        .variants
                        .iter()
                        .find(|v| v.name.as_ref() == struct_name)
                        .map(|v| {
                            let named: Vec<(Arc<str>, Ty)> = v
                                .fields
                                .iter()
                                .filter_map(|(n, ty)| n.as_ref().map(|k| (k.clone(), ty.clone())))
                                .collect();
                            (type_def.def_id, type_def.generics.len(), named)
                        })
                } else {
                    None
                }
            })
        } else {
            None
        }
        .or_else(|| {
            let td = if struct_name == "Self" {
                self.ctx.get_self_ty().and_then(|st| match &st.kind {
                    TyKind::Adt(def_id, _) => self.ctx.lookup_type(*def_id),
                    _ => None,
                })
            } else {
                self.ctx.lookup_type_by_name(struct_name)
            };
            td.and_then(|type_def| {
                if let TypeDefKind::Struct(struct_def) = &type_def.kind {
                    Some((
                        type_def.def_id,
                        type_def.generics.len(),
                        struct_def.fields.clone(),
                    ))
                } else {
                    None
                }
            })
        });

        if let Some((def_id, generics_len, struct_fields)) = struct_info {
            // Virtual `m: [[f32; N]; N]` literal form for `Mat3`/`Mat4` (while keeping `x_axis..w_axis` canonical).
            if matches!(struct_name, "Mat3" | "Mat4")
                && fields.len() == 1
                && fields[0].name.as_ref() == "m"
                && rest.is_none()
            {
                let n = if struct_name == "Mat4" { 4 } else { 3 };
                let expected_m = Ty::array(Ty::array(Ty::float(FloatTy::F32), n), n);
                let val_ty = if let Some(value) = &fields[0].value {
                    self.infer_expr(value)
                } else {
                    self.infer_ident(&fields[0].name, fields[0].span)
                };
                let _ = self.unify(&expected_m, &val_ty, fields[0].span);
                return Ty::adt(def_id, Vec::new());
            }
            // Create fresh type parameters for generics
            let substs: Vec<Ty> = (0..generics_len).map(|_| Ty::fresh_var()).collect();

            // Check each field
            for field in fields {
                let field_name = field.name.as_ref();
                let value_ty = if let Some(value) = &field.value {
                    self.infer_expr(value)
                } else {
                    // Shorthand field: `field` means `field: field`
                    if let Some(var_ty) = self.ctx.lookup_var(field_name) {
                        // A shorthand field moves the variable by value, so it
                        // consumes a linear local just like `field: field` would.
                        if self.borrow_depth == 0 {
                            self.consume_linear(field_name, span);
                        }
                        var_ty
                    } else {
                        self.error(
                            TypeError::UndefinedVariable {
                                name: field_name.to_string(),
                            },
                            span,
                        );
                        Ty::error()
                    }
                };

                // Find expected field type and unify
                if let Some((_, expected_ty)) =
                    struct_fields.iter().find(|(n, _)| n.as_ref() == field_name)
                {
                    // No-cloning: a linear value may be stored only in a field
                    // whose declared type is exactly that linear type (a linear
                    // aggregate). A generic/other field would erase tracking.
                    // Check the DECLARED field type before unification masks it.
                    if let Some(d) = self.linear_def_of(&value_ty) {
                        let field_ok =
                            matches!(&self.apply(expected_ty).kind, TyKind::Adt(pd, _) if *pd == d);
                        if !field_ok {
                            self.error(
                                TypeError::LinearInUnsupportedPosition {
                                    context: "a generic or non-linear struct field".to_string(),
                                },
                                span,
                            );
                        }
                    }
                    let _ = self.unify(expected_ty, &value_ty, span);
                } else {
                    self.error(
                        TypeError::UndefinedField {
                            ty: Ty::adt(def_id, substs.clone()),
                            field: field_name.to_string(),
                        },
                        span,
                    );
                }
            }

            // Handle struct update syntax (..other)
            if let Some(rest_expr) = rest {
                let rest_ty = self.infer_expr(rest_expr);
                let struct_ty = Ty::adt(def_id, substs.clone());
                let _ = self.unify(&rest_ty, &struct_ty, span);
            }

            return Ty::adt(def_id, substs);
        }

        if let Some((def_id, substs, variant_fields)) =
            self.enum_variant_named_constructor_info(path)
        {
            for field in fields {
                let field_name = field.name.as_ref();
                let value_ty = if let Some(value) = &field.value {
                    self.infer_expr(value)
                } else if let Some(var_ty) = self.ctx.lookup_var(field_name) {
                    var_ty
                } else {
                    self.error(
                        TypeError::UndefinedVariable {
                            name: field_name.to_string(),
                        },
                        span,
                    );
                    Ty::error()
                };

                if let Some((_, expected_ty)) = variant_fields
                    .iter()
                    .find(|(name, _)| name.as_ref() == field_name)
                {
                    let _ = self.unify(expected_ty, &value_ty, span);
                } else {
                    self.error(
                        TypeError::UndefinedField {
                            ty: Ty::adt(def_id, substs.clone()),
                            field: field_name.to_string(),
                        },
                        span,
                    );
                }
            }

            if let Some(rest_expr) = rest {
                let rest_ty = self.infer_expr(rest_expr);
                let enum_ty = Ty::adt(def_id, substs.clone());
                let _ = self.unify(&rest_ty, &enum_ty, span);
            }

            return Ty::adt(def_id, substs);
        }

        // Fallback: infer field types but return fresh variable
        for field in fields {
            if let Some(value) = &field.value {
                let _ = self.infer_expr(value);
            }
        }
        if let Some(rest_expr) = rest {
            let _ = self.infer_expr(rest_expr);
        }
        Ty::fresh_var()
    }

    // =========================================================================
    // PATTERN CHECKING
    // =========================================================================

    fn check_pattern(&mut self, pattern: &ast::Pattern, expected: &Ty) {
        // Bind pattern variables and check types
        self.bind_pattern(pattern, expected);
    }

    fn bind_pattern(&mut self, pattern: &ast::Pattern, ty: &Ty) {
        self.bind_pattern_mode(pattern, ty, PatBindMode::Move);
    }

    /// Bind a pattern's variables, threading the default binding mode of match
    /// ergonomics (RFC 2005). When a non-reference (structural) pattern is
    /// matched against a reference type `&T`/`&mut T`, the reference is peeled
    /// and the default binding mode becomes `ref`/`ref mut`, so each identifier
    /// leaf binds by reference. This makes `match &ev { Ev::Move { x, y } => *x }`
    /// and `let Point { x, y } = &p;` bind `x`/`y` as references, matching how
    /// the corpus dereferences them, instead of binding the bare field type and
    /// rejecting `*x` as "cannot be dereferenced".
    fn bind_pattern_mode(&mut self, pattern: &ast::Pattern, ty: &Ty, mode: PatBindMode) {
        // Non-reference patterns auto-deref the scrutinee and weaken the binding
        // mode; identifier, wildcard, and reference patterns do not.
        let mut ty = self.apply(ty);
        let mut mode = mode;
        if Self::pattern_peels_references(&pattern.kind) {
            while let TyKind::Ref(_, m, inner) = &ty.kind {
                mode = mode.weaken(*m);
                ty = self.apply(inner);
            }
        }
        let ty = &ty;
        match &pattern.kind {
            ast::PatternKind::Wildcard => {}
            ast::PatternKind::Ident {
                name, subpattern, ..
            } => {
                let bound = mode.apply_to(ty);
                self.ctx.define_var(name.name.clone(), bound.clone());
                // Track `#[linear]` bindings (lets, params, destructured fields)
                // for no-cloning enforcement.
                self.register_linear_local(name.name.as_ref(), &bound);
                if let Some(sub) = subpattern {
                    self.bind_pattern_mode(sub, ty, mode);
                }
            }
            ast::PatternKind::RefBind {
                mutability,
                name,
                subpattern,
            } => {
                let ref_mut = match mutability {
                    ast::Mutability::Mutable => Mutability::Mutable,
                    ast::Mutability::Immutable => Mutability::Immutable,
                };
                let bound = Ty::reference(None, ref_mut, ty.clone());
                self.ctx.define_var(name.name.clone(), bound.clone());
                self.register_linear_local(name.name.as_ref(), &bound);
                if let Some(sub) = subpattern {
                    self.bind_pattern_mode(sub, ty, mode);
                }
            }
            ast::PatternKind::Tuple(patterns) => {
                match &ty.kind {
                    TyKind::Tuple(elem_tys) => {
                        for (pat, elem_ty) in patterns.iter().zip(elem_tys.iter()) {
                            self.bind_pattern_mode(pat, elem_ty, mode);
                        }
                    }
                    // For inference variables or unknown types, generate fresh
                    // vars for each pattern element so variables get bound.
                    _ => {
                        for pat in patterns {
                            self.bind_pattern_mode(pat, &Ty::fresh_var(), mode);
                        }
                    }
                }
            }
            ast::PatternKind::Struct { path, fields, .. } => {
                // Look up struct definition to get field types
                let struct_name = path.last_ident().map(|i| &*i.name);
                let resolved_ty = self.apply(ty);

                // Extract field types before recursive calls to avoid borrow conflicts
                let field_types: Vec<_> = fields
                    .iter()
                    .map(|field| {
                        let field_name = field.name.as_ref();

                        // Try to get field type from ADT type
                        if let TyKind::Adt(def_id, substs) = &resolved_ty.kind {
                            if let Some(type_def) = self.ctx.lookup_type(*def_id) {
                                match &type_def.kind {
                                    TypeDefKind::Struct(struct_def) => {
                                        if let Some((_, t)) = struct_def
                                            .fields
                                            .iter()
                                            .find(|(n, _)| n.as_ref() == field_name)
                                        {
                                            return t.substitute_params(substs);
                                        }
                                    }
                                    TypeDefKind::Enum(enum_def) => {
                                        let variant_name =
                                            path.last_ident().map(|ident| ident.name.as_ref());
                                        if let Some(variant_name) = variant_name {
                                            if let Some(variant) =
                                                enum_def.variants.iter().find(|variant| {
                                                    variant.name.as_ref() == variant_name
                                                })
                                            {
                                                if let Some((_, t)) =
                                                    variant.fields.iter().find(|(name, _)| {
                                                        name.as_ref().is_some_and(|name| {
                                                            name.as_ref() == field_name
                                                        })
                                                    })
                                                {
                                                    return t.substitute_params(substs);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // Try by name
                        if let Some(name) = struct_name {
                            if let Some(type_def) = self.ctx.lookup_type_by_name(name) {
                                if let TypeDefKind::Struct(struct_def) = &type_def.kind {
                                    if let Some((_, t)) = struct_def
                                        .fields
                                        .iter()
                                        .find(|(n, _)| n.as_ref() == field_name)
                                    {
                                        return t.clone();
                                    }
                                }
                            }
                        }
                        if let Some((_, _, variant_fields)) =
                            self.enum_variant_named_constructor_info(path)
                        {
                            if let Some((_, t)) = variant_fields
                                .iter()
                                .find(|(name, _)| name.as_ref() == field_name)
                            {
                                return t.clone();
                            }
                        }
                        Ty::fresh_var()
                    })
                    .collect();

                // Now bind patterns with the extracted types, threading the
                // default binding mode so `match &S { S { x } => *x }` binds
                // `x` by reference.
                for (field, field_ty) in fields.iter().zip(field_types.iter()) {
                    self.bind_pattern_mode(&field.pattern, field_ty, mode);
                }
            }
            ast::PatternKind::TupleStruct { path, patterns, .. } => {
                // Extract field types before recursive calls to avoid borrow conflicts
                let resolved_ty = self.apply(ty);
                let field_types: Vec<_> = patterns
                    .iter()
                    .enumerate()
                    .map(|(i, _)| {
                        if let TyKind::Adt(def_id, substs) = &resolved_ty.kind {
                            if let Some(type_def) = self.ctx.lookup_type(*def_id) {
                                match &type_def.kind {
                                    TypeDefKind::Struct(struct_def) if struct_def.is_tuple => {
                                        return struct_def
                                            .fields
                                            .get(i)
                                            .map(|(_, ty)| ty.substitute_params(substs))
                                            .unwrap_or_else(Ty::fresh_var);
                                    }
                                    TypeDefKind::Enum(enum_def) => {
                                        let variant_name =
                                            path.last_ident().map(|ident| ident.name.as_ref());
                                        if let Some(variant_name) = variant_name {
                                            if Some(*def_id) == self.well_known_types.option
                                                && variant_name == "Some"
                                                && i == 0
                                            {
                                                if let Some(payload_ty) = substs.first() {
                                                    return payload_ty.clone();
                                                }
                                            }
                                            if let Some(variant) =
                                                enum_def.variants.iter().find(|variant| {
                                                    variant.name.as_ref() == variant_name
                                                })
                                            {
                                                return variant
                                                    .fields
                                                    .get(i)
                                                    .map(|(_, ty)| ty.substitute_params(substs))
                                                    .unwrap_or_else(Ty::fresh_var);
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Ty::fresh_var()
                    })
                    .collect();

                // Now bind patterns with the extracted types, threading the
                // default binding mode (see the struct arm above).
                for (pattern, field_ty) in patterns.iter().zip(field_types.iter()) {
                    self.bind_pattern_mode(pattern, field_ty, mode);
                }
            }
            ast::PatternKind::Slice(patterns) => {
                let elem_ty = if let TyKind::Slice(elem) | TyKind::Array(elem, _) = &ty.kind {
                    (**elem).clone()
                } else {
                    Ty::fresh_var()
                };
                for pat in patterns {
                    self.bind_pattern_mode(pat, &elem_ty, mode);
                }
            }
            ast::PatternKind::Or(patterns) => {
                // Or patterns do not peel references themselves; each alternative
                // re-derives the binding mode from the incoming type, so pass the
                // pre-peel `ty`/`mode` through unchanged.
                for pat in patterns {
                    self.bind_pattern_mode(pat, ty, mode);
                }
            }
            ast::PatternKind::Ref { pattern, .. } => {
                // An explicit reference pattern consumes one reference layer and
                // resets the default binding mode to move for the inner pattern.
                if let TyKind::Ref(_, _, inner) = &ty.kind {
                    self.bind_pattern_mode(pattern, inner, PatBindMode::Move);
                } else {
                    // When a `&x` pattern is used but the type isn't Ref
                    // (e.g. iterators yielding owned values), bind the inner
                    // pattern to the type directly - the `&` just dereferences.
                    self.bind_pattern_mode(pattern, ty, PatBindMode::Move);
                }
            }
            _ => {}
        }
    }

    /// Whether a pattern auto-dereferences a reference scrutinee and updates the
    /// default binding mode (RFC 2005). Structural patterns do; identifier,
    /// wildcard, reference, and the leaf patterns that bind nothing do not.
    fn pattern_peels_references(kind: &ast::PatternKind) -> bool {
        matches!(
            kind,
            ast::PatternKind::Struct { .. }
                | ast::PatternKind::TupleStruct { .. }
                | ast::PatternKind::Tuple(_)
                | ast::PatternKind::Slice(_)
        )
    }

    // =========================================================================
    // TYPE LOWERING
    // =========================================================================

    /// `s.parse::<T>()` on a string is `Result<T, str>`, as `json_parse` is.
    /// Without a turbofish `T` is left to the context (`let r: Result<i32,
    /// str> = s.parse();`). A `parse` method on any other type is an
    /// ordinary method call.
    fn infer_string_parse(
        &mut self,
        receiver: &ast::Expr,
        method: &ast::Ident,
        generics: &[ast::GenericArg],
        span: Span,
    ) -> Ty {
        let receiver_ty = self.infer_expr(receiver);
        let receiver_ty = self.apply(&receiver_ty);
        let is_string = match &receiver_ty.kind {
            TyKind::Str => true,
            TyKind::Ref(_, _, inner) => matches!(inner.kind, TyKind::Str),
            _ => false,
        };
        let Some(result) = self.well_known_types.result.filter(|_| is_string) else {
            return self.infer_method_call(receiver, method, &[], span);
        };
        let target = match generics.first() {
            Some(ast::GenericArg::Type(t)) => self.lower_type(t),
            _ => Ty::fresh_var(),
        };
        Ty::adt(result, vec![target, Ty::str()])
    }

    /// Lower an AST type to an internal type.
    pub fn lower_type(&mut self, ty: &ast::Type) -> Ty {
        match &ty.kind {
            ast::TypeKind::Never => Ty::never(),
            ast::TypeKind::Infer => Ty::fresh_var(),
            ast::TypeKind::Tuple(elems) => {
                Ty::tuple(elems.iter().map(|t| self.lower_type(t)).collect())
            }
            ast::TypeKind::Array { elem, len } => {
                let elem_ty = self.lower_type(elem);
                if let Some(size) = self.eval_const_expr(len) {
                    Ty::array(elem_ty, size)
                } else {
                    let const_param_name = match &len.kind {
                        ExprKind::Ident(id) => Some(id.name.as_ref()),
                        ExprKind::Path(p) if p.is_simple() => {
                            p.last_ident().map(|id| id.name.as_ref())
                        }
                        _ => None,
                    };
                    if let Some(name) = const_param_name {
                        if self.ctx.lookup_const_param(name).is_some() {
                            return Ty::with_annotations(
                                TyKind::Array(Box::new(elem_ty), 0),
                                vec![Arc::from(format!("ConstLenParam:{}", name))],
                            );
                        }
                    }
                    Ty::array(elem_ty, 0)
                }
            }
            ast::TypeKind::Slice(elem) => Ty::slice(self.lower_type(elem)),
            ast::TypeKind::Ref {
                lifetime,
                mutability,
                ty: inner,
            } => {
                let lt = lifetime
                    .as_ref()
                    .map(|l| Lifetime::new(l.name.name.as_ref()));
                let mut_ = match mutability {
                    ast::Mutability::Mutable => Mutability::Mutable,
                    ast::Mutability::Immutable => Mutability::Immutable,
                };
                Ty::reference(lt, mut_, self.lower_type(inner))
            }
            ast::TypeKind::Ptr {
                mutability,
                ty: inner,
            } => {
                let mut_ = match mutability {
                    ast::Mutability::Mutable => Mutability::Mutable,
                    ast::Mutability::Immutable => Mutability::Immutable,
                };
                Ty::ptr(mut_, self.lower_type(inner))
            }
            ast::TypeKind::BareFn {
                params,
                return_ty,
                is_unsafe,
                ..
            } => {
                let param_tys: Vec<_> = params.iter().map(|p| self.lower_type(&p.ty)).collect();
                let ret = return_ty
                    .as_ref()
                    .map(|t| self.lower_type(t))
                    .unwrap_or(Ty::unit());
                Ty::new(TyKind::Fn(FnTy {
                    params: param_tys,
                    ret: Box::new(ret),
                    is_unsafe: *is_unsafe,
                    abi: None,
                    effects: super::effects::EffectRow::empty(),
                    lifetime_params: Vec::new(),
                    is_variadic: false,
                }))
            }
            ast::TypeKind::Path(path) => self.lower_type_path(path),
            ast::TypeKind::TraitObject { bounds, .. } => {
                let trait_names: Vec<Arc<str>> = bounds
                    .iter()
                    .map(|b| {
                        b.path
                            .last_ident()
                            .map(|i| i.name.clone())
                            .unwrap_or(Arc::from("Unknown"))
                    })
                    .collect();
                Ty::new(TyKind::TraitObject(trait_names))
            }
            ast::TypeKind::WithEffect { ty: inner, effects } => {
                let mut base_ty = self.lower_type(inner);

                if let TyKind::Fn(mut fn_ty) = base_ty.kind.clone() {
                    fn_ty.effects = Self::effect_row_from_paths(effects);
                    base_ty.kind = TyKind::Fn(fn_ty);
                    return base_ty;
                }

                // Lower non-function annotations as compile-time type metadata.
                // During unification, annotated data types must match annotations.
                // Extract annotation strings from effect paths
                for effect in effects {
                    if let Some(ident) = effect.last_ident() {
                        if let Some(generics) = effect.last_generics() {
                            // Generic annotation: ColorSpace<Linear> → "ColorSpace:Linear"
                            for g in generics {
                                if let ast::GenericArg::Type(arg_ty) = g {
                                    if let ast::TypeKind::Path(p) = &arg_ty.kind {
                                        if let Some(arg_id) = p.last_ident() {
                                            let ann = format!("{}:{}", ident.name, arg_id.name);
                                            base_ty.annotations.push(Arc::from(ann.as_str()));
                                        }
                                    }
                                }
                            }
                        } else {
                            // Simple annotation: Pure → "Pure"
                            base_ty.annotations.push(ident.name.clone());
                        }
                    }
                }
                base_ty
            }
            ast::TypeKind::WithUnit { base, dim, .. } => {
                let base_ty = self.lower_type(base);
                match base_ty.kind {
                    TyKind::Float(_) => base_ty.with_unit_dim(*dim),
                    // Defensive: the parser only emits `WithUnit` for
                    // f64/f32 heads, so this arm is unreached in practice.
                    _ => base_ty,
                }
            }
            _ => Ty::fresh_var(),
        }
    }

    fn lower_type_path(&mut self, path: &ast::Path) -> Ty {
        // Check if it's a primitive type
        if let Some(ident) = path.last_ident() {
            let name = ident.name.as_ref();

            // Check for Self type first (resolves to the impl's self type)
            if name == "Self" {
                if let Some(self_ty) = self.ctx.get_self_ty() {
                    return self_ty.clone();
                }
            }

            // Check for primitive types
            if let Some(ty) = self.lookup_primitive(name) {
                return ty;
            }

            // Check type parameters in scope
            if let Some(ty) = self.ctx.lookup_type_param(name) {
                return ty.clone();
            }

            // Box<T>, Rc<T>, Arc<T>: heap pointer to T (Rc/Arc carry a refcount header).
            // A user type with the same name takes priority.
            if matches!(name, "Box" | "Rc" | "Arc") && self.ctx.lookup_type_by_name(name).is_none()
            {
                if let Some([ast::GenericArg::Type(inner)]) = path.last_generics() {
                    let inner_ty = self.lower_type(inner);
                    return Ty::ptr(Mutability::Mutable, inner_ty);
                }
            }

            // Vec<T>: built-in growable vector carrying its element type T.
            // A user type named Vec takes priority.
            if name == "Vec" && self.ctx.lookup_type_by_name(name).is_none() {
                if let Some([ast::GenericArg::Type(inner)]) = path.last_generics() {
                    let inner_ty = self.lower_type(inner);
                    return Ty::vec(inner_ty);
                }
                return Ty::vec(Ty::fresh_var());
            }

            // HashMap<K, V> / BTreeMap<K, V>: built-in maps carrying key/value types.
            // A user type with the same name takes priority.
            if matches!(name, "HashMap" | "BTreeMap")
                && self.ctx.lookup_type_by_name(name).is_none()
            {
                if let Some(generics) = path.last_generics() {
                    let type_args: Vec<Ty> = generics
                        .iter()
                        .filter_map(|arg| match arg {
                            ast::GenericArg::Type(ty) => Some(self.lower_type(ty)),
                            _ => None,
                        })
                        .collect();
                    if type_args.len() == 2 {
                        return Ty::adt(DefId::DUMMY, type_args);
                    }
                }
                return Ty::adt(DefId::DUMMY, vec![Ty::fresh_var(), Ty::fresh_var()]);
            }

            // Look up type definition by name
            if let Some(type_def) = self.ctx.lookup_type_by_name(name) {
                let def_id = type_def.def_id;
                let expected_arity = type_def.generics.len();
                // Get type arguments from path if present. Preserve a non-f32
                // scalar type argument on `Vec2<T>`/`Vec3<T>`/`Vec4<T>` (such as
                // `Vec3<u32>`) so field reads return `u32`, while `Vec3<f32>`
                // remains compatible with bare `Vec3`.
                let substs: Vec<Ty> = if expected_arity == 0 {
                    if matches!(name, "Vec2" | "Vec3" | "Vec4") {
                        if let Some([ast::GenericArg::Type(elem_ast)]) = path.last_generics() {
                            let elem_ty = self.lower_type(elem_ast);
                            if matches!(elem_ty.kind, TyKind::Float(FloatTy::F32)) {
                                Vec::new()
                            } else {
                                vec![elem_ty]
                            }
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    }
                } else if let Some(generics) = path.last_generics() {
                    generics
                        .iter()
                        .filter_map(|arg| {
                            if let ast::GenericArg::Type(ty) = arg {
                                Some(self.lower_type(&ty))
                            } else {
                                None
                            }
                        })
                        .collect()
                } else {
                    // Fresh type variables for unspecified generics
                    type_def.generics.iter().map(|_| Ty::fresh_var()).collect()
                };
                return Ty::adt(def_id, substs);
            }
        }

        // Fallback: return fresh variable for unknown types
        Ty::fresh_var()
    }

    fn lower_primitive(&mut self, prim: &ast::PrimitiveType) -> Ty {
        match prim {
            ast::PrimitiveType::Bool => Ty::bool(),
            ast::PrimitiveType::Char => Ty::char(),
            ast::PrimitiveType::Str => Ty::str(),
            ast::PrimitiveType::I8 => Ty::int(IntTy::I8),
            ast::PrimitiveType::I16 => Ty::int(IntTy::I16),
            ast::PrimitiveType::I32 => Ty::int(IntTy::I32),
            ast::PrimitiveType::I64 => Ty::int(IntTy::I64),
            ast::PrimitiveType::I128 => Ty::int(IntTy::I128),
            ast::PrimitiveType::Isize => Ty::int(IntTy::Isize),
            ast::PrimitiveType::U8 => Ty::int(IntTy::U8),
            ast::PrimitiveType::U16 => Ty::int(IntTy::U16),
            ast::PrimitiveType::U32 => Ty::int(IntTy::U32),
            ast::PrimitiveType::U64 => Ty::int(IntTy::U64),
            ast::PrimitiveType::U128 => Ty::int(IntTy::U128),
            ast::PrimitiveType::Usize => Ty::int(IntTy::Usize),
            ast::PrimitiveType::F16 => Ty::float(FloatTy::F16),
            ast::PrimitiveType::F32 => Ty::float(FloatTy::F32),
            ast::PrimitiveType::F64 => Ty::float(FloatTy::F64),
        }
    }

    fn lookup_primitive(&self, name: &str) -> Option<Ty> {
        match name {
            "bool" => Some(Ty::bool()),
            "char" => Some(Ty::char()),
            "str" => Some(Ty::str()),
            "i8" => Some(Ty::int(IntTy::I8)),
            "i16" => Some(Ty::int(IntTy::I16)),
            "i32" => Some(Ty::int(IntTy::I32)),
            "i64" => Some(Ty::int(IntTy::I64)),
            "i128" => Some(Ty::int(IntTy::I128)),
            "isize" => Some(Ty::int(IntTy::Isize)),
            "u8" => Some(Ty::int(IntTy::U8)),
            "u16" => Some(Ty::int(IntTy::U16)),
            "u32" => Some(Ty::int(IntTy::U32)),
            "u64" => Some(Ty::int(IntTy::U64)),
            "u128" => Some(Ty::int(IntTy::U128)),
            "usize" => Some(Ty::int(IntTy::Usize)),
            "f32" => Some(Ty::float(FloatTy::F32)),
            "f64" => Some(Ty::float(FloatTy::F64)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::effects::{Effect, EffectRow};
    use super::super::unify::{self, Unifier};
    use super::*;
    use crate::ast::{self, ExprKind, Literal as AstLiteral, NodeId};
    use crate::lexer::Span;

    // =====================================================================
    // Test helpers
    // =====================================================================

    fn dummy_span() -> Span {
        Span::dummy()
    }

    fn make_expr(kind: ExprKind) -> ast::Expr {
        ast::Expr {
            kind,
            span: dummy_span(),
            id: NodeId::DUMMY,
            attrs: Vec::new(),
        }
    }

    fn int_lit(value: u128, suffix: Option<ast::IntSuffix>) -> AstLiteral {
        AstLiteral::Int {
            value,
            suffix,
            base: crate::lexer::IntBase::Decimal,
        }
    }

    fn float_lit(value: f64, suffix: Option<ast::FloatSuffix>) -> AstLiteral {
        AstLiteral::Float { value, suffix }
    }

    // =====================================================================
    // 1. Literal inference
    // =====================================================================

    #[test]
    fn unsuffixed_int_gets_infer_int() {
        // Unsuffixed integer literals must produce InferKind::Int so that
        // later unification can default them to i32 or coerce to context.
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let ty = infer.infer_literal(&int_lit(42, None));

        match &ty.kind {
            TyKind::Infer(it) => assert_eq!(it.kind, InferKind::Int),
            other => panic!("expected Infer(Int), got {:?}", other),
        }
    }

    #[test]
    fn suffixed_int_i32() {
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let ty = infer.infer_literal(&int_lit(42, Some(ast::IntSuffix::I32)));
        assert_eq!(ty, Ty::int(IntTy::I32));
    }

    #[test]
    fn suffixed_int_u64() {
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let ty = infer.infer_literal(&int_lit(0, Some(ast::IntSuffix::U64)));
        assert_eq!(ty, Ty::int(IntTy::U64));
    }

    #[test]
    fn unsuffixed_float_gets_infer_float() {
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let ty = infer.infer_literal(&float_lit(2.5, None));

        match &ty.kind {
            TyKind::Infer(it) => assert_eq!(it.kind, InferKind::Float),
            other => panic!("expected Infer(Float), got {:?}", other),
        }
    }

    #[test]
    fn suffixed_float_f32() {
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let ty = infer.infer_literal(&float_lit(1.0, Some(ast::FloatSuffix::F32)));
        assert_eq!(ty, Ty::float(FloatTy::F32));
    }

    #[test]
    fn bool_literal() {
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        assert_eq!(infer.infer_literal(&AstLiteral::Bool(true)), Ty::bool());
        assert_eq!(infer.infer_literal(&AstLiteral::Bool(false)), Ty::bool());
    }

    #[test]
    fn char_literal() {
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        assert_eq!(infer.infer_literal(&AstLiteral::Char('x')), Ty::char());
    }

    #[test]
    fn str_literal_is_owned_str() {
        // BuildLang strings are owned; string literals get `str` not `&str`.
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let ty = infer.infer_literal(&AstLiteral::Str {
            value: "hello".into(),
            is_raw: false,
        });
        assert_eq!(ty, Ty::str());
    }

    #[test]
    fn byte_literal_is_u8() {
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        assert_eq!(
            infer.infer_literal(&AstLiteral::Byte(b'A')),
            Ty::int(IntTy::U8)
        );
    }

    #[test]
    fn byte_string_is_ref_u8_array() {
        // b"hello" should be &'static [u8; 5]
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let ty = infer.infer_literal(&AstLiteral::ByteStr {
            value: b"hello".to_vec(),
            is_raw: false,
        });
        let expected = Ty::reference(
            Some(Lifetime::static_lifetime()),
            Mutability::Immutable,
            Ty::array(Ty::int(IntTy::U8), 5),
        );
        assert_eq!(ty, expected);
    }

    // =====================================================================
    // 2. Unification properties
    // =====================================================================

    #[test]
    fn unify_reflexivity_primitives() {
        // Reflexivity: unify(T, T) must succeed for any concrete T.
        // This is the identity law of the unification relation.
        for ty in &[
            Ty::int(IntTy::I32),
            Ty::bool(),
            Ty::char(),
            Ty::str(),
            Ty::float(FloatTy::F64),
            Ty::unit(),
            Ty::never(),
        ] {
            let subst = unify::unify(ty, ty).unwrap();
            assert!(
                subst.is_empty(),
                "reflexive unify of {} produced bindings",
                ty
            );
        }
    }

    #[test]
    fn unify_reflexivity_compound() {
        // Reflexivity for compound types: tuples, arrays, functions.
        let tuple = Ty::tuple(vec![Ty::int(IntTy::I32), Ty::bool()]);
        assert!(unify::unify(&tuple, &tuple).unwrap().is_empty());

        let arr = Ty::array(Ty::int(IntTy::I32), 3);
        assert!(unify::unify(&arr, &arr).unwrap().is_empty());

        let func = Ty::function(vec![Ty::int(IntTy::I32)], Ty::bool());
        assert!(unify::unify(&func, &func).unwrap().is_empty());
    }

    #[test]
    fn unify_symmetry() {
        // Symmetry: if unify(A, B) binds ?a -> T, then unify(B, A) must
        // produce the same resolved type. Order must not matter.
        let v = TyVarId::fresh();
        let var = Ty::var(v);
        let concrete = Ty::int(IntTy::I64);

        let s1 = unify::unify(&var, &concrete).unwrap();
        assert_eq!(s1.get(v), Some(&concrete));

        let v2 = TyVarId::fresh();
        let var2 = Ty::var(v2);
        let s2 = unify::unify(&concrete, &var2).unwrap();
        assert_eq!(s2.get(v2), Some(&concrete));
    }

    #[test]
    fn unify_symmetry_two_vars() {
        // When unifying two vars, direction should not matter for resolution.
        let a = TyVarId::fresh();
        let b = TyVarId::fresh();

        let mut u = Unifier::new();
        u.unify(&Ty::var(a), &Ty::var(b)).unwrap();
        u.unify(&Ty::var(b), &Ty::int(IntTy::I32)).unwrap();

        // Both must resolve to i32 regardless of which was unified first.
        assert_eq!(u.apply(&Ty::var(a)), Ty::int(IntTy::I32));
        assert_eq!(u.apply(&Ty::var(b)), Ty::int(IntTy::I32));
    }

    #[test]
    fn occurs_check_prevents_infinite_type() {
        // Occurs check: unifying ?a with a type that contains ?a must fail.
        // Without this, the substitution {?a -> (?a, bool)} would loop forever.
        let v = TyVarId::fresh();
        let var = Ty::var(v);
        let cyclic = Ty::tuple(vec![var.clone(), Ty::bool()]);

        let result = unify::unify(&var, &cyclic);
        assert!(
            result.is_err(),
            "occurs check should reject ?a ~ (?a, bool)"
        );
    }

    #[test]
    fn occurs_check_nested() {
        // Nested occurs check: ?a ~ fn(?a) -> bool
        let v = TyVarId::fresh();
        let var = Ty::var(v);
        let func = Ty::function(vec![var.clone()], Ty::bool());

        assert!(unify::unify(&var, &func).is_err());
    }

    #[test]
    fn occurs_check_through_array() {
        let v = TyVarId::fresh();
        let var = Ty::var(v);
        let arr = Ty::array(var.clone(), 1);

        assert!(unify::unify(&var, &arr).is_err());
    }

    #[test]
    fn never_is_bottom_type() {
        // Never (!) is the bottom type: it unifies with everything.
        // This is essential for soundness of diverging expressions.
        let never = Ty::never();
        for ty in &[
            Ty::int(IntTy::I32),
            Ty::bool(),
            Ty::str(),
            Ty::tuple(vec![Ty::int(IntTy::I32)]),
            Ty::function(vec![], Ty::unit()),
        ] {
            assert!(
                unify::unify(&never, ty).is_ok(),
                "! should unify with {}",
                ty
            );
            assert!(
                unify::unify(ty, &never).is_ok(),
                "{} should unify with !",
                ty
            );
        }
    }

    #[test]
    fn error_type_absorbs() {
        // Error type unifies with anything for error recovery.
        let err = Ty::error();
        assert!(unify::unify(&err, &Ty::int(IntTy::I32)).is_ok());
        assert!(unify::unify(&Ty::bool(), &err).is_ok());
    }

    #[test]
    fn infer_var_unifies_like_regular_var() {
        // InferKind::Int variables bind to concrete types through unification,
        // just like plain Var - they just carry fallback info.
        let infer_ty = Ty::new(TyKind::Infer(InferTy {
            var: TyVarId::fresh(),
            kind: InferKind::Int,
        }));
        let concrete = Ty::int(IntTy::I32);
        assert!(unify::unify(&infer_ty, &concrete).is_ok());
    }

    // =====================================================================
    // 3. Bidirectional flow
    // =====================================================================

    #[test]
    fn check_expr_constrains_literal() {
        // Checking mode: check_expr(expr, expected) should unify the
        // inferred type with the expected type. A bare integer literal
        // checked against i64 should resolve without error.
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);

        let expr = make_expr(ExprKind::Literal(int_lit(42, None)));
        let result = infer.check_expr(&expr, &Ty::int(IntTy::I64));

        // Result should be compatible with i64 (InferKind::Int unifies with any int)
        assert!(
            infer.errors().is_empty(),
            "check_expr should not produce errors"
        );
        // The resolved type might still be Infer(Int) or i64 depending on
        // whether the unifier collapsed it, but no error is the key property.
        let _ = result;
    }

    #[test]
    fn check_expr_rejects_type_mismatch() {
        // Checking mode must reject impossible coercions: bool vs i32.
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);

        let expr = make_expr(ExprKind::Literal(AstLiteral::Bool(true)));
        let _ = infer.check_expr(&expr, &Ty::int(IntTy::I32));

        assert!(
            !infer.errors().is_empty(),
            "bool checked against i32 should error"
        );
    }

    #[test]
    fn if_else_branches_unify() {
        // if-else is a classic bidirectional case: both branches must
        // have the same type. We test this by building an if-else where
        // both branches are bool literals - the result should be bool.
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);

        let cond = make_expr(ExprKind::Literal(AstLiteral::Bool(true)));
        let then_expr = make_expr(ExprKind::Literal(AstLiteral::Bool(true)));
        let else_expr = make_expr(ExprKind::Literal(AstLiteral::Bool(false)));

        let then_block = ast::Block {
            stmts: vec![ast::Stmt::new(
                ast::StmtKind::Expr(Box::new(then_expr)),
                dummy_span(),
            )],
            span: dummy_span(),
            id: NodeId::DUMMY,
        };

        let result = infer.infer_if(&cond, &then_block, Some(&else_expr), dummy_span());
        assert!(infer.errors().is_empty());
        assert_eq!(result, Ty::bool());
    }

    #[test]
    fn if_without_else_is_unit() {
        // if without else must return unit, since the else path implicitly
        // yields (). The then-branch is also unified with unit.
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);

        let cond = make_expr(ExprKind::Literal(AstLiteral::Bool(true)));
        let then_expr = make_expr(ExprKind::Literal(AstLiteral::Bool(true)));
        let then_block = ast::Block {
            stmts: vec![ast::Stmt::new(
                ast::StmtKind::Semi(Box::new(then_expr)),
                dummy_span(),
            )],
            span: dummy_span(),
            id: NodeId::DUMMY,
        };

        let result = infer.infer_if(&cond, &then_block, None, dummy_span());
        assert_eq!(result, Ty::unit());
    }

    #[test]
    fn if_else_mismatched_branches_errors() {
        // If then-branch is bool and else-branch is i32, unification should
        // fail and produce a type error.
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);

        let cond = make_expr(ExprKind::Literal(AstLiteral::Bool(true)));
        let then_expr = make_expr(ExprKind::Literal(AstLiteral::Bool(true)));
        let else_expr = make_expr(ExprKind::Literal(int_lit(1, Some(ast::IntSuffix::I32))));

        let then_block = ast::Block {
            stmts: vec![ast::Stmt::new(
                ast::StmtKind::Expr(Box::new(then_expr)),
                dummy_span(),
            )],
            span: dummy_span(),
            id: NodeId::DUMMY,
        };

        let _ = infer.infer_if(&cond, &then_block, Some(&else_expr), dummy_span());
        assert!(
            !infer.errors().is_empty(),
            "mismatched if-else branches must error"
        );
    }

    // =====================================================================
    // 4. Function call inference
    // =====================================================================

    #[test]
    fn call_infers_return_type_from_signature() {
        // Given a function fn(i32) -> bool in scope, calling it with an
        // i32 argument should produce bool.
        let mut ctx = TypeContext::new();
        ctx.define_var(
            "is_positive",
            Ty::function(vec![Ty::int(IntTy::I32)], Ty::bool()),
        );

        let mut infer = TypeInfer::new(&mut ctx);

        let func = make_expr(ExprKind::Ident(ast::Ident::dummy("is_positive")));
        let arg = make_expr(ExprKind::Literal(int_lit(5, Some(ast::IntSuffix::I32))));
        let result = infer.infer_call(&func, &[arg], dummy_span());

        assert!(infer.errors().is_empty());
        assert_eq!(result, Ty::bool());
    }

    #[test]
    fn call_generic_instantiation_from_args() {
        // A generic identity function fn(?T) -> ?T should have its type
        // parameter instantiated from the argument type.
        let v = TyVarId::fresh();
        let scheme = TypeScheme::poly(vec![v], Ty::function(vec![Ty::var(v)], Ty::var(v)));

        let mut ctx = TypeContext::new();
        ctx.define_var_scheme("identity", scheme);

        let mut infer = TypeInfer::new(&mut ctx);

        let func = make_expr(ExprKind::Ident(ast::Ident::dummy("identity")));
        let arg = make_expr(ExprKind::Literal(AstLiteral::Bool(true)));
        let result = infer.infer_call(&func, &[arg], dummy_span());

        assert!(infer.errors().is_empty());
        // The return type should resolve to bool after instantiation + unification
        let resolved = infer.apply(&result);
        assert_eq!(resolved, Ty::bool());
    }

    #[test]
    fn call_arity_mismatch() {
        let mut ctx = TypeContext::new();
        ctx.define_var("f", Ty::function(vec![Ty::int(IntTy::I32)], Ty::bool()));

        let mut infer = TypeInfer::new(&mut ctx);

        let func = make_expr(ExprKind::Ident(ast::Ident::dummy("f")));
        // Pass two args to a one-param function
        let arg1 = make_expr(ExprKind::Literal(int_lit(1, Some(ast::IntSuffix::I32))));
        let arg2 = make_expr(ExprKind::Literal(int_lit(2, Some(ast::IntSuffix::I32))));
        let _ = infer.infer_call(&func, &[arg1, arg2], dummy_span());

        assert!(!infer.errors().is_empty(), "wrong arity should error");
    }

    #[test]
    fn call_infers_var_function_from_usage() {
        // When the callee is an unresolved type variable, inference should
        // construct a function type from the call-site arguments and unify.
        let a = TyVarId::fresh();
        let mut ctx = TypeContext::new();
        ctx.define_var("mystery", Ty::var(a));

        let mut infer = TypeInfer::new(&mut ctx);

        let func = make_expr(ExprKind::Ident(ast::Ident::dummy("mystery")));
        let arg = make_expr(ExprKind::Literal(AstLiteral::Bool(true)));
        let ret = infer.infer_call(&func, &[arg], dummy_span());

        assert!(infer.errors().is_empty());
        // The variable should now be bound to fn(bool) -> ?ret
        let resolved = infer.apply(&Ty::var(a));
        match &resolved.kind {
            TyKind::Fn(fn_ty) => {
                assert_eq!(fn_ty.params.len(), 1);
                assert_eq!(fn_ty.params[0], Ty::bool());
            }
            _ => panic!("expected function type, got {}", resolved),
        }
        let _ = ret;
    }

    #[test]
    fn call_propagates_callee_effects() {
        // When calling a function with effects, those effects should be
        // accumulated into the caller's effect row.
        let io_row = EffectRow::closed(vec![Effect::io()]);
        let fn_ty = Ty::function_with_effects(vec![Ty::str()], Ty::unit(), io_row);

        let mut ctx = TypeContext::new();
        ctx.define_var("print", fn_ty);

        let mut infer = TypeInfer::new(&mut ctx);
        assert!(infer.current_effect_row().is_empty());

        let func = make_expr(ExprKind::Ident(ast::Ident::dummy("print")));
        let arg = make_expr(ExprKind::Literal(AstLiteral::Str {
            value: "hi".into(),
            is_raw: false,
        }));
        let _ = infer.infer_call(&func, &[arg], dummy_span());

        assert!(infer.current_effect_row().has_io());
    }

    // =====================================================================
    // 5. Effect inference
    // =====================================================================

    #[test]
    fn large_unsuffixed_int_literal_widens_to_i64() {
        // A literal that exceeds i32 range must NOT default to i32 (which would
        // silently truncate, e.g. money in cents or a 64-bit hash).
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let lit = AstLiteral::Int {
            value: 9223372036854775000,
            suffix: None,
            base: crate::lexer::IntBase::Decimal,
        };
        assert_eq!(
            infer.infer_literal(&lit),
            Ty::int(IntTy::I64),
            "a literal exceeding i32 must widen (no silent truncation)"
        );
    }

    #[test]
    fn huge_unsuffixed_int_literal_widens_to_i128() {
        // A literal that exceeds i64 range widens further to i128.
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let lit = AstLiteral::Int {
            value: 18446744073709551615, // u64::MAX, > i64::MAX
            suffix: None,
            base: crate::lexer::IntBase::Decimal,
        };
        assert_eq!(infer.infer_literal(&lit), Ty::int(IntTy::I128));
    }

    #[test]
    fn small_unsuffixed_int_literal_stays_inferred() {
        // Values that fit i32 keep the existing inference behavior (default i32).
        let mut ctx = TypeContext::new();
        let mut infer = TypeInfer::new(&mut ctx);
        let lit = AstLiteral::Int {
            value: 100000,
            suffix: None,
            base: crate::lexer::IntBase::Decimal,
        };
        let ty = infer.infer_literal(&lit);
        assert!(
            matches!(ty.kind, TyKind::Infer(_)),
            "small literals stay inferred, got {ty:?}"
        );
    }

    #[test]
    fn pure_function_has_empty_effects() {
        // A pure function (no `with` clause) should have an empty effect row.
        let fn_ty = Ty::function(vec![Ty::int(IntTy::I32)], Ty::int(IntTy::I32));
        match &fn_ty.kind {
            TyKind::Fn(f) => assert!(f.effects.is_empty()),
            _ => panic!("expected Fn"),
        }
    }

    #[test]
    fn io_function_has_io_effect() {
        let io_row = EffectRow::closed(vec![Effect::io()]);
        let fn_ty = Ty::function_with_effects(vec![Ty::str()], Ty::unit(), io_row.clone());
        match &fn_ty.kind {
            TyKind::Fn(f) => {
                assert!(f.effects.has_io());
                assert!(!f.effects.is_empty());
            }
            _ => panic!("expected Fn"),
        }
    }

    #[test]
    fn effect_accumulation_across_calls() {
        // Calling two functions with different effects should accumulate
        // both effects in the caller's row.
        let io_row = EffectRow::closed(vec![Effect::io()]);
        let err_row = EffectRow::closed(vec![Effect::error(Ty::str())]);

        let mut ctx = TypeContext::new();
        ctx.define_var("read", Ty::function_with_effects(vec![], Ty::str(), io_row));
        ctx.define_var(
            "parse",
            Ty::function_with_effects(vec![Ty::str()], Ty::int(IntTy::I32), err_row),
        );

        let mut infer = TypeInfer::new(&mut ctx);

        let read_fn = make_expr(ExprKind::Ident(ast::Ident::dummy("read")));
        let _ = infer.infer_call(&read_fn, &[], dummy_span());

        let parse_fn = make_expr(ExprKind::Ident(ast::Ident::dummy("parse")));
        let arg = make_expr(ExprKind::Literal(AstLiteral::Str {
            value: "42".into(),
            is_raw: false,
        }));
        let _ = infer.infer_call(&parse_fn, &[arg], dummy_span());

        let effects = infer.current_effect_row();
        assert!(effects.has_io(), "should have IO from read()");
        assert!(effects.has_error(), "should have Error from parse()");
    }

    #[test]
    fn effect_row_merge_is_union() {
        // Merging two effect rows should produce the set union.
        let row1 = EffectRow::closed(vec![Effect::io()]);
        let row2 = EffectRow::closed(vec![Effect::error(Ty::str())]);
        let merged = row1.merge(&row2);

        assert!(merged.has_io());
        assert!(merged.has_error());
    }

    #[test]
    fn empty_effect_row_is_pure() {
        let row = EffectRow::empty();
        assert!(row.is_empty());
        assert!(!row.has_io());
        assert!(row.is_closed());
    }

    // =====================================================================
    // Additional properties
    // =====================================================================

    #[test]
    fn transitive_unification_chain() {
        // If ?a ~ ?b and ?b ~ ?c and ?c ~ i32, then ?a must resolve to i32.
        let a = TyVarId::fresh();
        let b = TyVarId::fresh();
        let c = TyVarId::fresh();

        let mut u = Unifier::new();
        u.unify(&Ty::var(a), &Ty::var(b)).unwrap();
        u.unify(&Ty::var(b), &Ty::var(c)).unwrap();
        u.unify(&Ty::var(c), &Ty::int(IntTy::I32)).unwrap();

        assert_eq!(u.apply(&Ty::var(a)), Ty::int(IntTy::I32));
        assert_eq!(u.apply(&Ty::var(b)), Ty::int(IntTy::I32));
        assert_eq!(u.apply(&Ty::var(c)), Ty::int(IntTy::I32));
    }

    #[test]
    fn unify_tuple_element_wise() {
        // Unifying (i32, ?a) with (i32, bool) must bind ?a -> bool.
        let a = TyVarId::fresh();
        let t1 = Ty::tuple(vec![Ty::int(IntTy::I32), Ty::var(a)]);
        let t2 = Ty::tuple(vec![Ty::int(IntTy::I32), Ty::bool()]);

        let subst = unify::unify(&t1, &t2).unwrap();
        assert_eq!(subst.get(a), Some(&Ty::bool()));
    }

    #[test]
    fn unify_function_binds_return() {
        // Unifying fn(?a) -> ?b with fn(i32) -> bool should bind both.
        let a = TyVarId::fresh();
        let b = TyVarId::fresh();

        let t1 = Ty::function(vec![Ty::var(a)], Ty::var(b));
        let t2 = Ty::function(vec![Ty::int(IntTy::I32)], Ty::bool());

        let subst = unify::unify(&t1, &t2).unwrap();
        assert_eq!(subst.get(a), Some(&Ty::int(IntTy::I32)));
        assert_eq!(subst.get(b), Some(&Ty::bool()));
    }

    #[test]
    fn unify_array_requires_same_length() {
        let a1 = Ty::array(Ty::int(IntTy::I32), 3);
        let a2 = Ty::array(Ty::int(IntTy::I32), 5);
        assert!(unify::unify(&a1, &a2).is_err(), "[i32; 3] != [i32; 5]");

        // Same length should succeed
        let a3 = Ty::array(Ty::int(IntTy::I32), 3);
        assert!(unify::unify(&a1, &a3).is_ok());
    }

    #[test]
    fn type_scheme_instantiation_is_fresh() {
        // Two instantiations of the same scheme must produce independent
        // type variables so they can unify to different concrete types.
        let v = TyVarId::fresh();
        let scheme = TypeScheme::poly(vec![v], Ty::function(vec![Ty::var(v)], Ty::var(v)));

        let inst1 = scheme.instantiate();
        let inst2 = scheme.instantiate();

        assert_ne!(inst1, inst2, "each instantiation should use fresh vars");

        // But both should have the same *shape*: fn(?a) -> ?a
        match (&inst1.kind, &inst2.kind) {
            (TyKind::Fn(f1), TyKind::Fn(f2)) => {
                assert_eq!(f1.params.len(), 1);
                assert_eq!(f2.params.len(), 1);
                // Param and return should be the same var within each instance
                assert_eq!(f1.params[0], *f1.ret);
                assert_eq!(f2.params[0], *f2.ret);
                // But different between instances
                assert_ne!(f1.params[0], f2.params[0]);
            }
            _ => panic!("expected function types"),
        }
    }

    // =====================================================================
    // Exhaustiveness checking helpers
    // =====================================================================

    #[test]
    fn extract_wildcard_covers_all() {
        let pat = ast::Pattern::wildcard(dummy_span());
        let covered = extract_covered_variants(&pat);
        assert_eq!(covered, vec!["*"]);
    }

    #[test]
    fn extract_ident_covers_all() {
        let pat = ast::Pattern::ident(ast::Ident::dummy("x"), ast::Mutability::Immutable);
        let covered = extract_covered_variants(&pat);
        assert_eq!(covered, vec!["*"]);
    }

    #[test]
    fn extract_path_variant() {
        let path = ast::Path::from_ident(ast::Ident::dummy("None"));
        let pat = ast::Pattern::new(ast::PatternKind::Path(path), dummy_span());
        let covered = extract_covered_variants(&pat);
        assert_eq!(covered, vec!["None"]);
    }

    #[test]
    fn extract_tuple_struct_variant() {
        let path = ast::Path::from_ident(ast::Ident::dummy("Some"));
        let pat = ast::Pattern::new(
            ast::PatternKind::TupleStruct {
                path,
                patterns: vec![ast::Pattern::wildcard(dummy_span())],
            },
            dummy_span(),
        );
        let covered = extract_covered_variants(&pat);
        assert_eq!(covered, vec!["Some"]);
    }

    #[test]
    fn extract_or_pattern_collects_all() {
        let p1 = ast::Pattern::new(
            ast::PatternKind::Path(ast::Path::from_ident(ast::Ident::dummy("A"))),
            dummy_span(),
        );
        let p2 = ast::Pattern::new(
            ast::PatternKind::Path(ast::Path::from_ident(ast::Ident::dummy("B"))),
            dummy_span(),
        );
        let pat = ast::Pattern::new(ast::PatternKind::Or(vec![p1, p2]), dummy_span());
        let covered = extract_covered_variants(&pat);
        assert_eq!(covered, vec!["A", "B"]);
    }

    #[test]
    fn extract_struct_pattern_variant() {
        let path = ast::Path::from_ident(ast::Ident::dummy("Point"));
        let pat = ast::Pattern::new(
            ast::PatternKind::Struct {
                path,
                fields: vec![],
                rest: None,
            },
            dummy_span(),
        );
        let covered = extract_covered_variants(&pat);
        assert_eq!(covered, vec!["Point"]);
    }

    // =====================================================================
    // Borrow checker tests
    // =====================================================================

    #[test]
    fn borrow_state_tracks_borrows() {
        let mut state = super::super::ty::BorrowState::new();
        let _lt = state.add_borrow(Arc::from("x"), None, false);
        assert!(state.has_any_borrow("x"));
        assert!(!state.has_mut_borrow("x"));
    }

    #[test]
    fn borrow_state_tracks_mut_borrows() {
        let mut state = super::super::ty::BorrowState::new();
        state.add_borrow(Arc::from("x"), None, true);
        assert!(state.has_any_borrow("x"));
        assert!(state.has_mut_borrow("x"));
    }

    #[test]
    fn borrow_state_scope_expiry() {
        let mut state = super::super::ty::BorrowState::new();
        state.push_scope();
        state.add_borrow(Arc::from("x"), None, true);
        assert!(state.has_mut_borrow("x"));
        state.pop_scope();
        assert!(!state.has_any_borrow("x"));
    }

    #[test]
    fn borrow_state_outer_persists_through_inner() {
        let mut state = super::super::ty::BorrowState::new();
        state.add_borrow(Arc::from("x"), None, true);
        state.push_scope();
        // Borrow from outer scope still visible in inner scope
        assert!(state.has_mut_borrow("x"));
        state.pop_scope();
        // Still active after inner scope ends
        assert!(state.has_mut_borrow("x"));
    }

    #[test]
    fn borrow_state_multiple_shared_ok() {
        let mut state = super::super::ty::BorrowState::new();
        state.add_borrow(Arc::from("x"), None, false);
        state.add_borrow(Arc::from("x"), None, false);
        state.add_borrow(Arc::from("x"), None, false);
        assert!(state.has_any_borrow("x"));
        assert!(!state.has_mut_borrow("x"));
        assert_eq!(state.borrows_of("x").len(), 3);
    }

    #[test]
    fn borrow_state_nested_scope_expiry() {
        let mut state = super::super::ty::BorrowState::new();
        state.push_scope(); // depth 1
        state.add_borrow(Arc::from("x"), None, true);
        state.push_scope(); // depth 2
        state.add_borrow(Arc::from("y"), None, false);
        assert!(state.has_mut_borrow("x"));
        assert!(state.has_any_borrow("y"));
        state.pop_scope(); // back to 1: y's borrow dies
        assert!(state.has_mut_borrow("x"));
        assert!(!state.has_any_borrow("y"));
        state.pop_scope(); // back to 0: x's borrow dies
        assert!(!state.has_any_borrow("x"));
    }

    #[test]
    fn lifetime_var_id_is_fresh() {
        let a = super::super::ty::LifetimeVarId::fresh();
        let b = super::super::ty::LifetimeVarId::fresh();
        assert_ne!(a, b);
    }

    #[test]
    fn lifetime_kind_display() {
        let named = super::super::ty::LifetimeKind::Named(Arc::from("a"));
        assert_eq!(format!("{}", named), "'a");
        let stat = super::super::ty::LifetimeKind::Static;
        assert_eq!(format!("{}", stat), "'static");
    }

    // =====================================================================
    // Interprocedural lifetime analysis tests
    // =====================================================================

    #[test]
    fn fn_ty_with_lifetimes_constructor() {
        use super::super::ty::{Ty, TyKind};
        let fn_ty = Ty::function_with_lifetimes(
            vec![Ty::reference(
                Some(super::super::ty::Lifetime::new("a")),
                super::super::ty::Mutability::Immutable,
                Ty::int(super::super::ty::IntTy::I32),
            )],
            Ty::reference(
                Some(super::super::ty::Lifetime::new("a")),
                super::super::ty::Mutability::Immutable,
                Ty::int(super::super::ty::IntTy::I32),
            ),
            vec![Arc::from("a")],
        );
        if let TyKind::Fn(ref ft) = &fn_ty.kind {
            assert_eq!(ft.lifetime_params.len(), 1);
            assert_eq!(ft.lifetime_params[0].as_ref(), "a");
        } else {
            panic!("expected FnTy");
        }
    }

    #[test]
    fn fn_ty_lifetime_params_preserved_through_substitute() {
        use super::super::ty::{Substitution, Ty, TyKind};
        let fn_ty = Ty::function_with_lifetimes(
            vec![Ty::fresh_var()],
            Ty::int(super::super::ty::IntTy::I32),
            vec![Arc::from("a"), Arc::from("b")],
        );
        // Substitute with an empty substitution - lifetime params must survive
        let subst = Substitution::new();
        let result = fn_ty.substitute(&subst);
        if let TyKind::Fn(ref ft) = &result.kind {
            assert_eq!(ft.lifetime_params.len(), 2);
            assert_eq!(ft.lifetime_params[0].as_ref(), "a");
            assert_eq!(ft.lifetime_params[1].as_ref(), "b");
        } else {
            panic!("expected FnTy");
        }
    }

    #[test]
    fn fn_ty_lifetime_params_preserved_through_freshen() {
        use super::super::ty::{Ty, TyKind};
        let fn_ty = Ty::function_with_lifetimes(
            vec![Ty::param(Arc::from("T"), 0)],
            Ty::param(Arc::from("T"), 0),
            vec![Arc::from("a")],
        );
        let freshened = fn_ty.freshen_params();
        if let TyKind::Fn(ref ft) = &freshened.kind {
            assert_eq!(ft.lifetime_params.len(), 1);
            assert_eq!(ft.lifetime_params[0].as_ref(), "a");
        } else {
            panic!("expected FnTy");
        }
    }

    #[test]
    fn fn_ty_display_with_lifetimes() {
        use super::super::ty::Ty;
        let fn_ty = Ty::function_with_lifetimes(
            vec![Ty::int(super::super::ty::IntTy::I32)],
            Ty::bool(),
            vec![Arc::from("a"), Arc::from("b")],
        );
        let display = format!("{}", fn_ty);
        assert!(display.starts_with("for<'a, 'b>"));
        assert!(display.contains("fn("));
    }

    #[test]
    fn fn_ty_default_has_no_lifetime_params() {
        use super::super::ty::{Ty, TyKind};
        let fn_ty = Ty::function(vec![Ty::int(super::super::ty::IntTy::I32)], Ty::bool());
        if let TyKind::Fn(ref ft) = &fn_ty.kind {
            assert!(ft.lifetime_params.is_empty());
        } else {
            panic!("expected FnTy");
        }
    }
}

/// Source id of the first token in a macro's token trees.
/// A statement that always leaves the enclosing block: `return`, `break`,
/// `continue`, or a `panic!`-family macro, as an expression statement.
fn stmt_diverges(stmt: &ast::Stmt) -> bool {
    let expr = match &stmt.kind {
        ast::StmtKind::Expr(e) | ast::StmtKind::Semi(e) => e,
        _ => return false,
    };
    expr_diverges(expr)
}

fn expr_diverges(expr: &ast::Expr) -> bool {
    match &expr.kind {
        ExprKind::Return(_) | ExprKind::Break { .. } | ExprKind::Continue { .. } => true,
        ExprKind::Paren(inner) => expr_diverges(inner),
        ExprKind::Macro { path, .. } => path.segments.last().is_some_and(|s| {
            matches!(
                s.ident.name.as_ref(),
                "panic" | "unreachable" | "todo" | "unimplemented"
            )
        }),
        ExprKind::Block(b) => b.stmts.iter().any(stmt_diverges),
        _ => false,
    }
}

fn first_token_source(trees: &[ast::TokenTree]) -> Option<SourceId> {
    trees.iter().find_map(|tree| match tree {
        ast::TokenTree::Token(tok) => Some(tok.span.source_id),
        ast::TokenTree::Delimited { tokens, span, .. } => {
            first_token_source(tokens).or(Some(span.source_id))
        }
    })
}

/// Exact fix for a format macro whose first argument is not a string literal:
/// insert a literal with one `{}` per top-level argument. With one argument
/// the edit is what the program needs (`println!(x)` becomes
/// `println!("{}", x)`); with several, the original first argument may have
/// been meant as a format string, so the fix needs review.
fn format_arg_fix(
    macro_name: &str,
    first: &ast::TokenTree,
    args: &[ast::TokenTree],
) -> Option<crate::diagnostics::Fix> {
    let start = match first {
        ast::TokenTree::Token(token) => token.span,
        ast::TokenTree::Delimited { span, .. } => *span,
    };
    if start.start.0 == 0 && start.end.0 == 0 {
        return None;
    }
    let commas = args
        .iter()
        .filter(|tree| {
            matches!(
                tree,
                ast::TokenTree::Token(Token {
                    kind: TokenKind::Comma,
                    ..
                })
            )
        })
        .count();
    // A trailing comma does not start another argument.
    let trailing = matches!(
        args.last(),
        Some(ast::TokenTree::Token(Token {
            kind: TokenKind::Comma,
            ..
        }))
    );
    let count = commas + 1 - usize::from(trailing);
    let placeholders = vec!["{}"; count].join(" ");
    Some(crate::diagnostics::Fix::insert(
        format!(
            "pass the value through a `{{}}` placeholder: `{}!(\"{}\", ...)`",
            macro_name, placeholders
        ),
        start,
        format!("\"{}\", ", placeholders),
        count == 1,
    ))
}
