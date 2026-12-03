// ===============================================================================
// BUILDLANG COMPILER - COMPILE-TIME CFG OWNERSHIP, ESCAPE & LINEAR VERIFIER
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! Pillar 6 compile-time MIR ownership, escape, borrow, and strict-linear
//! conservation verifier (`buildc check --strict-ownership --ownership-manifest-json`,
//! `buildc build --strict-ownership`, and `--sovereign-audit --strict-ownership`).
//!
//! Operates strictly at compile time over a lowered [`MirModule`] with zero
//! runtime overhead, implementing four Polonius-inspired CFG dataflow analyses:
//! 1. **Use-After-Move & Double-Move (`use_after_move`)**: exact path-sensitive
//!    forward CFG dataflow over the `Uninit | Live | Moved | MaybeMoved` lattice
//!    for owned and `#[linear]` locals, allowing re-initialization after move.
//! 2. **Strict `#[linear]` Resource Conservation (`linear_resource_leak`)**:
//!    proves every `#[linear]` value is consumed on every exit path (normal
//!    return, early return, branch merge) and never overwritten while live.
//! 3. **Dangling Reference & Slice Escape (`dangling_escape`)**: forward CFG
//!    provenance dataflow rejecting references or slices pointing to
//!    function-local stack places that escape via return, global store, or
//!    out-pointer store, or are dereferenced after their owner is moved/dropped.
//! 4. **Aliasing Mutable Borrow Rejection (`aliasing_mutable_borrow`)**:
//!    Polonius-style loan-liveness analysis using exact statement-level backward
//!    liveness to reject overlapping active `&mut x` / `&x` loans and mutations
//!    to borrowed places while permitting non-overlapping sequential,
//!    branch-disjoint, and field-disjoint borrows.
//!
//! Propagates findings via deterministic reverse-call-graph BFS to produce
//! canonical shortest call-chain witnesses and seals `buildlang.ownership-audit/v1`
//! with `manifest_sha256`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::codegen::analysis::cfg::{
    block_id_index, callee_name, reachable_blocks, stmt_uses_local, terminator_successors,
    terminator_uses_local,
};
use crate::codegen::analysis::liveness;
use crate::codegen::ir::{
    LocalId, MirBlock, MirFunction, MirModule, MirPlace, MirRValue, MirStmtKind, MirTerminator,
    MirType, MirValue, PlaceProjection, TypeDefKind,
};

/// Canonical schema identifier for `--ownership-manifest-json`.
pub const OWNERSHIP_MANIFEST_SCHEMA: &str = "buildlang.ownership-audit/v1";

/// Memory-safety and ownership hazard category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipViolationKind {
    /// Use, borrow, or double-move of a moved or maybe-moved owned/linear local.
    UseAfterMove,
    /// Unconsumed `#[linear]` resource on a return/exit path or overwrite while live.
    LinearResourceLeak,
    /// Reference or slice pointing to a function-local stack place or moved owner escapes or is used.
    DanglingEscape,
    /// Overlapping active mutable borrow or mutation/move of a place with a live borrow.
    AliasingMutableBorrow,
}

/// Fail-closed ownership soundness violation with call-chain witness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipViolation {
    /// Affected caller or defining function.
    pub function: String,
    /// Memory-safety hazard category.
    pub kind: OwnershipViolationKind,
    /// Ordered shortest call chain from `function` to triggering operation.
    pub call_chain: Vec<String>,
    /// Terminal trigger token (e.g. `use_after_move(x)@bb2`).
    pub trigger: String,
    /// Human-readable fail-closed diagnostic message.
    pub message: String,
}

/// Per-function ownership and memory-safety summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionOwnershipRecord {
    /// Function name.
    pub name: String,
    /// True iff zero direct or transitive ownership hazards reach this function.
    pub memory_safe: bool,
    /// Sorted direct hazard kinds inside this function.
    pub direct_hazards: Vec<OwnershipViolationKind>,
    /// Sorted transitive hazard kinds reachable from this function.
    pub transitive_hazards: Vec<OwnershipViolationKind>,
    /// Sorted direct in-module callees.
    pub callees: Vec<String>,
}

/// Canonical module-level ownership soundness manifest (`buildlang.ownership-audit/v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipManifest {
    /// Schema tag (`buildlang.ownership-audit/v1`).
    pub schema: String,
    /// Audited module name or source path.
    pub module: String,
    /// True when zero direct or transitive ownership/memory-safety hazards exist.
    pub ownership_safe: bool,
    /// Total functions audited.
    pub function_count: usize,
    /// Number of functions proven free of ownership/memory-safety hazards.
    pub clean_function_count: usize,
    /// Total violations across all functions.
    pub violation_count: usize,
    /// True iff `violation_count == 0`.
    pub passed: bool,
    /// Sorted per-function records.
    pub functions: Vec<FunctionOwnershipRecord>,
    /// Sorted fail-closed violations.
    pub violations: Vec<OwnershipViolation>,
    /// Lowercase hex SHA-256 over the canonical JSON payload (excluding this field).
    pub manifest_sha256: String,
}

#[derive(Serialize)]
struct OwnershipManifestHashPayload<'a> {
    schema: &'a str,
    module: &'a str,
    ownership_safe: bool,
    function_count: usize,
    clean_function_count: usize,
    violation_count: usize,
    passed: bool,
    functions: &'a [FunctionOwnershipRecord],
    violations: &'a [OwnershipViolation],
}

/// Recompute the canonical SHA-256 digest of an [`OwnershipManifest`].
pub fn compute_ownership_manifest_sha256(manifest: &OwnershipManifest) -> Result<String, String> {
    let payload = OwnershipManifestHashPayload {
        schema: &manifest.schema,
        module: &manifest.module,
        ownership_safe: manifest.ownership_safe,
        function_count: manifest.function_count,
        clean_function_count: manifest.clean_function_count,
        violation_count: manifest.violation_count,
        passed: manifest.passed,
        functions: &manifest.functions,
        violations: &manifest.violations,
    };
    let bytes = serde_json::to_vec(&payload)
        .map_err(|e| format!("ownership manifest serialize error: {e}"))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

// ============================================================================
// OWNERSHIP CLASSIFICATION HELPERS
// ============================================================================

fn local_name(func: &MirFunction, id: LocalId) -> String {
    func.locals
        .iter()
        .find(|l| l.id == id)
        .and_then(|l| l.name.as_ref())
        .map(|n| n.to_string())
        .unwrap_or_else(|| format!("_{}", id.0))
}

fn local_type(func: &MirFunction, id: LocalId) -> Option<&MirType> {
    func.locals.iter().find(|l| l.id == id).map(|l| &l.ty)
}

fn is_linear_local(func: &MirFunction, id: LocalId) -> bool {
    func.locals
        .iter()
        .find(|l| l.id == id)
        .is_some_and(|l| l.annotations.iter().any(|a| a.as_ref() == "linear"))
}

fn is_ref_or_slice_type(ty: &MirType) -> bool {
    matches!(ty, MirType::Ptr(_) | MirType::Slice(_))
}

fn is_owned_type_inner(ty: &MirType, module: &MirModule, visiting: &mut BTreeSet<String>) -> bool {
    match ty {
        MirType::Vec(_) | MirType::Map(_, _) => true,
        MirType::Struct(name) => {
            if name.as_ref() == "BuildString" || name.as_ref() == "String" {
                return true;
            }
            if !visiting.insert(name.to_string()) {
                return false;
            }
            let owned = module.types.iter().any(|td| {
                if td.name.as_ref() != name.as_ref() {
                    return false;
                }
                match &td.kind {
                    TypeDefKind::Struct { fields, .. } => fields
                        .iter()
                        .any(|(_, fty)| is_owned_type_inner(fty, module, visiting)),
                    TypeDefKind::Union { variants } => variants
                        .iter()
                        .any(|(_, fty)| is_owned_type_inner(fty, module, visiting)),
                    TypeDefKind::Enum { variants, .. } => variants.iter().any(|v| {
                        v.fields
                            .iter()
                            .any(|(_, fty)| is_owned_type_inner(fty, module, visiting))
                    }),
                }
            });
            visiting.remove(name.as_ref());
            owned
        }
        MirType::Array(elem, _) | MirType::Option(elem) => {
            is_owned_type_inner(elem, module, visiting)
        }
        MirType::Tuple(elems) => elems
            .iter()
            .any(|e| is_owned_type_inner(e, module, visiting)),
        _ => false,
    }
}

fn is_owned_type(ty: &MirType, module: &MirModule) -> bool {
    let mut visiting = BTreeSet::new();
    is_owned_type_inner(ty, module, &mut visiting)
}

fn is_tracked_move_local(func: &MirFunction, id: LocalId, module: &MirModule) -> bool {
    if is_linear_local(func, id) {
        return true;
    }
    local_type(func, id).is_some_and(|ty| is_owned_type(ty, module))
}

/// Compiler-synthesized unnamed temporary handles (`_11 = *a`, `_14 = _11`) created by
/// dereferencing a `&Vec<T>` / `&mut Vec<T>` / `&Map<K, V>` parameter or reference and
/// passed exclusively to non-consuming runtime intrinsics (`build_hvec_get_*`,
/// `build_hvec_set_*`, `build_hvec_len`, `build_hvec_push_*`, etc.).
///
/// Under `--superopt`, CSE shares a single `_11 = *a` across multiple `_14 = Use(_11)`
/// temporaries in the same block; those handle copies borrow `*a` (whose reference
/// lifetime and aliasing are already audited via `loans` and `check_dangling_ref_use`)
/// rather than moving an owned heap allocation.
fn compute_deref_borrow_handle_temps(
    func: &MirFunction,
    blocks: &[MirBlock],
    module: &MirModule,
) -> BTreeSet<u32> {
    let mut cands: BTreeSet<u32> = func
        .locals
        .iter()
        .filter(|l| {
            !l.is_param
                && l.name.is_none()
                && !is_linear_local(func, l.id)
                && matches!(l.ty, MirType::Vec(_) | MirType::Map(_, _))
        })
        .map(|l| l.id.0)
        .collect();

    if cands.is_empty() {
        return cands;
    }

    let mut changed = true;
    while changed && !cands.is_empty() {
        changed = false;
        let snapshot = cands.clone();
        for &cid in &snapshot {
            let lid = LocalId(cid);
            let mut def_count = 0usize;
            let mut valid = true;

            for b in blocks {
                for st in &b.stmts {
                    match &st.kind {
                        MirStmtKind::Assign { dest, value } if *dest == lid => {
                            def_count += 1;
                            let ok_rhs = match value {
                                MirRValue::Deref { .. } => true,
                                MirRValue::Use(MirValue::Local(src)) => cands.contains(&src.0),
                                _ => false,
                            };
                            if !ok_rhs {
                                valid = false;
                                break;
                            }
                        }
                        MirStmtKind::Assign { dest, value } => {
                            let ok_use = match value {
                                MirRValue::Use(MirValue::Local(src)) if *src == lid => {
                                    cands.contains(&dest.0)
                                }
                                MirRValue::Len(place)
                                    if place.local == lid && place.projections.is_empty() =>
                                {
                                    *dest != lid
                                }
                                MirRValue::IndexAccess {
                                    base: MirValue::Local(base_id),
                                    index,
                                    elem_ty,
                                } if *base_id == lid => {
                                    *dest != lid
                                        && !matches!(index, MirValue::Local(ix) if *ix == lid)
                                        && !is_owned_type(elem_ty, module)
                                }
                                _ => !stmt_uses_local(&st.kind, lid),
                            };
                            if !ok_use {
                                valid = false;
                                break;
                            }
                        }
                        MirStmtKind::IndexStore {
                            base: MirValue::Local(base_id),
                            index,
                            elem_ty,
                            value,
                        } if *base_id == lid => {
                            let mut val_uses = Vec::new();
                            collect_rvalue_reads(value, &mut val_uses);
                            collect_rvalue_moves(value, &mut val_uses);
                            if matches!(index, MirValue::Local(ix) if *ix == lid)
                                || val_uses.contains(&lid)
                                || is_owned_type(elem_ty, module)
                            {
                                valid = false;
                                break;
                            }
                        }
                        MirStmtKind::StorageLive(_) | MirStmtKind::StorageDead(_) => {}
                        _ => {
                            if stmt_uses_local(&st.kind, lid) {
                                valid = false;
                                break;
                            }
                        }
                    }
                }
                if !valid {
                    break;
                }
                if terminator_uses_local(&b.terminator, lid) {
                    let ok_term = match &b.terminator {
                        Some(MirTerminator::Call {
                            func: callee, dest, ..
                        }) => {
                            dest.as_ref().is_none_or(|d| *d != lid)
                                && is_borrowing_runtime_call(callee)
                        }
                        _ => false,
                    };
                    if !ok_term {
                        valid = false;
                        break;
                    }
                } else if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
                    if *d == lid {
                        valid = false;
                        break;
                    }
                }
            }

            if !valid || def_count == 0 {
                cands.remove(&cid);
                changed = true;
            }
        }
    }

    cands
}

/// True when a MIR runtime intrinsic borrows container/string handles by pointer
/// rather than consuming ownership (e.g. `build_vec_push`, `build_vec_get`,
/// `build_hmap_get`, `build_string_len`). Destructors (`*_free`, `*_drop`,
/// `*_destroy`) are NOT borrowing calls: they consume ownership.
fn is_borrowing_runtime_call(func_val: &MirValue) -> bool {
    let Some(name) = callee_name(func_val) else {
        return false;
    };
    if name.ends_with("_free") || name.ends_with("_drop") || name.ends_with("_destroy") {
        return false;
    }
    name.starts_with("build_hvec_")
        || name.starts_with("build_vec_")
        || name.starts_with("build_hmap_")
        || name.starts_with("build_map_")
        || name.starts_with("build_string_")
        || name.starts_with("build_str_")
        || name.starts_with("build_print")
        || name == "printf"
        || name == "puts"
}

// ============================================================================
// LATTICE 1: PATH-SENSITIVE OWNERSHIP & STRICT LINEAR CONSERVATION
// ============================================================================

/// Exact 4-point ownership lattice:
/// `Uninit < { Live, Moved } < MaybeMoved` (with `Uninit ⊔ Moved = Moved`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnershipState {
    Uninit,
    Live,
    Moved,
    MaybeMoved,
}

impl OwnershipState {
    fn join(self, other: Self) -> Self {
        use OwnershipState::*;
        match (self, other) {
            (a, b) if a == b => a,
            (MaybeMoved, _) | (_, MaybeMoved) => MaybeMoved,
            (Live, Moved) | (Moved, Live) => MaybeMoved,
            (Live, Uninit) | (Uninit, Live) => MaybeMoved,
            (Moved, Uninit) | (Uninit, Moved) => Moved,
            _ => MaybeMoved,
        }
    }

    fn is_moved_or_maybe(self) -> bool {
        matches!(self, Self::Moved | Self::MaybeMoved)
    }

    fn is_live_or_maybe(self) -> bool {
        matches!(self, Self::Live | Self::MaybeMoved)
    }
}

type OwnershipEnv = BTreeMap<u32, OwnershipState>;

fn join_ownership_envs(envs: &[&OwnershipEnv]) -> OwnershipEnv {
    let mut all_keys: BTreeSet<u32> = BTreeSet::new();
    for e in envs {
        all_keys.extend(e.keys().copied());
    }
    let mut out = OwnershipEnv::new();
    for k in all_keys {
        let mut acc: Option<OwnershipState> = None;
        for e in envs {
            let st = e.get(&k).copied().unwrap_or(OwnershipState::Uninit);
            acc = Some(match acc {
                None => st,
                Some(prev) => prev.join(st),
            });
        }
        if let Some(st) = acc {
            out.insert(k, st);
        }
    }
    out
}

fn collect_rvalue_reads(rv: &MirRValue, out: &mut Vec<LocalId>) {
    fn push_val(v: &MirValue, out: &mut Vec<LocalId>) {
        if let MirValue::Local(l) = v {
            out.push(*l);
        }
    }
    fn push_place(p: &MirPlace, out: &mut Vec<LocalId>) {
        out.push(p.local);
        for proj in &p.projections {
            if let PlaceProjection::Index(idx) = proj {
                out.push(*idx);
            }
        }
    }
    match rv {
        MirRValue::Ref { place, .. }
        | MirRValue::AddressOf { place, .. }
        | MirRValue::Discriminant(place)
        | MirRValue::Len(place) => push_place(place, out),
        MirRValue::FieldAccess { base, .. } => push_val(base, out),
        MirRValue::IndexAccess { base, index, .. } => {
            push_val(base, out);
            push_val(index, out);
        }
        MirRValue::Deref { ptr, .. } => push_val(ptr, out),
        MirRValue::BinaryOp { left, right, .. } => {
            push_val(left, out);
            push_val(right, out);
        }
        MirRValue::UnaryOp { operand, .. } => push_val(operand, out),
        MirRValue::TextureSample {
            texture,
            sampler,
            coords,
        } => {
            push_val(texture, out);
            push_val(sampler, out);
            push_val(coords, out);
        }
        MirRValue::Use(_)
        | MirRValue::Aggregate { .. }
        | MirRValue::Repeat { .. }
        | MirRValue::Cast { .. }
        | MirRValue::VariantField { .. }
        | MirRValue::NullaryOp(..)
        | MirRValue::AddressOfGlobal { .. } => {}
    }
}

fn collect_rvalue_moves(rv: &MirRValue, out: &mut Vec<LocalId>) {
    let mut push_val = |v: &MirValue| {
        if let MirValue::Local(l) = v {
            out.push(*l);
        }
    };
    match rv {
        MirRValue::Use(v) => push_val(v),
        MirRValue::Aggregate { operands, .. } => operands.iter().for_each(&mut push_val),
        MirRValue::Repeat { value, .. } => push_val(value),
        MirRValue::Cast { value, .. } => push_val(value),
        MirRValue::VariantField { base, .. } => push_val(base),
        _ => {}
    }
}

// ============================================================================
// LATTICE 2: ESCAPE / PROVENANCE DATAFLOW
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    /// Points into a stack local (or by-value param) of the current function.
    LocalStack(u32),
    /// Derived from a reference/slice parameter passed in by the caller.
    ParamRef(u32),
    /// Derived from a module global / static.
    GlobalStatic,
}

type ProvEnv = BTreeMap<u32, BTreeSet<Origin>>;

fn union_prov_envs(envs: &[&ProvEnv]) -> ProvEnv {
    let mut out = ProvEnv::new();
    for e in envs {
        for (&k, set) in *e {
            out.entry(k).or_default().extend(set.iter().copied());
        }
    }
    out
}

fn eval_rvalue_provenance(
    rv: &MirRValue,
    dest: Option<LocalId>,
    func: &MirFunction,
    module: &MirModule,
    prov: &ProvEnv,
) -> BTreeSet<Origin> {
    let mut out = BTreeSet::new();
    match rv {
        MirRValue::Ref { place, .. } | MirRValue::AddressOf { place, .. } => {
            if matches!(place.projections.first(), Some(PlaceProjection::Deref)) {
                if let Some(p) = prov.get(&place.local.0) {
                    out.extend(p.iter().copied());
                } else if func
                    .locals
                    .iter()
                    .any(|l| l.id == place.local && l.is_param && is_ref_or_slice_type(&l.ty))
                {
                    out.insert(Origin::ParamRef(place.local.0));
                } else {
                    out.insert(Origin::LocalStack(place.local.0));
                }
            } else {
                out.insert(Origin::LocalStack(place.local.0));
            }
        }
        MirRValue::AddressOfGlobal { .. } => {
            out.insert(Origin::GlobalStatic);
        }
        MirRValue::Use(MirValue::Local(src))
        | MirRValue::Cast {
            value: MirValue::Local(src),
            ..
        } => {
            if let Some(p) = prov.get(&src.0) {
                out.extend(p.iter().copied());
            }
        }
        MirRValue::Aggregate { operands, .. } => {
            for op in operands {
                if let MirValue::Local(l) = op {
                    if let Some(p) = prov.get(&l.0) {
                        out.extend(p.iter().copied());
                    }
                }
            }
        }
        MirRValue::FieldAccess {
            base: MirValue::Local(src),
            ..
        }
        | MirRValue::IndexAccess {
            base: MirValue::Local(src),
            ..
        }
        | MirRValue::VariantField {
            base: MirValue::Local(src),
            ..
        } => {
            if let Some(p) = prov.get(&src.0) {
                out.extend(p.iter().copied());
            } else if dest
                .and_then(|d| local_type(func, d))
                .is_some_and(is_ref_or_slice_type)
                && local_type(func, *src)
                    .is_some_and(|ty| is_owned_type(ty, module) || matches!(ty, MirType::Array(..)))
            {
                out.insert(Origin::LocalStack(src.0));
            }
        }
        _ => {}
    }
    out
}

// ============================================================================
// LATTICE 3: POLONIUS-INSPIRED LOAN & STATEMENT-LEVEL LIVENESS
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LoanInfo {
    id: u32,
    owner: LocalId,
    /// Optional first field projection ordinal for field-disjoint borrow precision.
    field_idx: Option<u32>,
    is_mut: bool,
    block_id: u32,
    stmt_idx: usize,
}

impl LoanInfo {
    fn overlaps_place(&self, owner: LocalId, field_idx: Option<u32>) -> bool {
        if self.owner != owner {
            return false;
        }
        match (self.field_idx, field_idx) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    }

    fn conflicts_with(&self, other: &LoanInfo) -> bool {
        self.id != other.id
            && (self.is_mut || other.is_mut)
            && self.overlaps_place(other.owner, other.field_idx)
    }
}

fn first_field_projection(place: &MirPlace) -> Option<u32> {
    for proj in &place.projections {
        match proj {
            PlaceProjection::Field(idx, _, _) => return Some(*idx),
            PlaceProjection::Deref => return None,
            _ => {}
        }
    }
    None
}

type LoanEnv = BTreeMap<u32, BTreeSet<u32>>;

fn union_loan_envs(envs: &[&LoanEnv]) -> LoanEnv {
    let mut out = LoanEnv::new();
    for e in envs {
        for (&k, set) in *e {
            out.entry(k).or_default().extend(set.iter().copied());
        }
    }
    out
}

/// Compute exact statement-level backward liveness:
/// `live_after[block_idx][stmt_idx]` is the set of `LocalId`s live immediately
/// AFTER statement `stmt_idx` in block `block_idx`.
fn compute_stmt_live_after(func: &MirFunction, blocks: &[MirBlock]) -> Vec<Vec<BTreeSet<u32>>> {
    let blk_live = liveness::compute(func);
    let all_locals: Vec<LocalId> = func.locals.iter().map(|l| l.id).collect();
    let mut live_after_all = Vec::with_capacity(blocks.len());

    for (bi, block) in blocks.iter().enumerate() {
        let mut live: BTreeSet<u32> = blk_live
            .live_out
            .get(bi)
            .map(|s| s.iter().map(|l| l.0).collect())
            .unwrap_or_default();

        // Walk backward over terminator first.
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &block.terminator {
            live.remove(&d.0);
        }
        for &x in &all_locals {
            if terminator_uses_local(&block.terminator, x) {
                live.insert(x.0);
            }
        }

        let mut per_stmt = vec![BTreeSet::new(); block.stmts.len()];
        for (si, stmt) in block.stmts.iter().enumerate().rev() {
            per_stmt[si] = live.clone();
            if let MirStmtKind::Assign { dest, .. } = &stmt.kind {
                live.remove(&dest.0);
            }
            for &x in &all_locals {
                if stmt_uses_local(&stmt.kind, x) {
                    live.insert(x.0);
                }
            }
        }
        live_after_all.push(per_stmt);
    }
    live_after_all
}

// ============================================================================
// PER-FUNCTION DIRECT OWNERSHIP, ESCAPE, LINEAR & BORROW AUDIT
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct DirectHazard {
    kind: OwnershipViolationKind,
    trigger: String,
    message: String,
}

fn analyze_function_direct(func: &MirFunction, module: &MirModule) -> Vec<DirectHazard> {
    let Some(blocks) = &func.blocks else {
        return Vec::new();
    };
    if blocks.is_empty() {
        return Vec::new();
    }

    let n = blocks.len();
    let id_to_idx = block_id_index(blocks);
    let entry = id_to_idx.get(&0).copied().unwrap_or(0);
    let reachable = reachable_blocks(blocks);

    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, b) in blocks.iter().enumerate() {
        if !reachable[i] {
            continue;
        }
        for s in terminator_successors(&b.terminator, &id_to_idx) {
            if s < n && reachable[s] {
                preds[s].push(i);
            }
        }
    }

    // Tracked move locals (owned types + #[linear] locals, excluding compiler-synthesized
    // unnamed deref-borrow Vec/Map handle temporaries shared by superopt CSE).
    let deref_borrow_temps = compute_deref_borrow_handle_temps(func, blocks, module);
    let tracked: BTreeSet<u32> = func
        .locals
        .iter()
        .filter(|l| {
            !deref_borrow_temps.contains(&l.id.0) && is_tracked_move_local(func, l.id, module)
        })
        .map(|l| l.id.0)
        .collect();
    let linear_locals: BTreeSet<u32> = func
        .locals
        .iter()
        .filter(|l| is_linear_local(func, l.id))
        .map(|l| l.id.0)
        .collect();

    // Index all direct borrow-creation sites into deterministic LoanIds.
    let mut loans: Vec<LoanInfo> = Vec::new();
    let mut site_to_loan: BTreeMap<(usize, usize), u32> = BTreeMap::new();
    for (bi, block) in blocks.iter().enumerate() {
        if !reachable[bi] {
            continue;
        }
        for (si, stmt) in block.stmts.iter().enumerate() {
            if let MirStmtKind::Assign {
                value: MirRValue::Ref { is_mut, place } | MirRValue::AddressOf { is_mut, place },
                ..
            } = &stmt.kind
            {
                if !matches!(place.projections.first(), Some(PlaceProjection::Deref)) {
                    let id = loans.len() as u32;
                    loans.push(LoanInfo {
                        id,
                        owner: place.local,
                        field_idx: first_field_projection(place),
                        is_mut: *is_mut,
                        block_id: block.id.0,
                        stmt_idx: si,
                    });
                    site_to_loan.insert((bi, si), id);
                }
            }
        }
    }

    // ---- Fixpoint 1: OwnershipState ----
    let mut own_in: Vec<Option<OwnershipEnv>> = vec![None; n];
    let mut own_out: Vec<Option<OwnershipEnv>> = vec![None; n];
    {
        let mut init = OwnershipEnv::new();
        for l in &func.locals {
            if tracked.contains(&l.id.0) {
                init.insert(
                    l.id.0,
                    if l.is_param {
                        OwnershipState::Live
                    } else {
                        OwnershipState::Uninit
                    },
                );
            }
        }
        own_in[entry] = Some(init);
    }

    let mut changed = true;
    while changed {
        changed = false;
        for bi in 0..n {
            if !reachable[bi] {
                continue;
            }
            if bi != entry {
                let pred_envs: Vec<&OwnershipEnv> = preds[bi]
                    .iter()
                    .filter_map(|&p| own_out[p].as_ref())
                    .collect();
                if pred_envs.is_empty() {
                    continue;
                }
                let joined = join_ownership_envs(&pred_envs);
                if own_in[bi].as_ref() != Some(&joined) {
                    own_in[bi] = Some(joined);
                    changed = true;
                }
            } else if !preds[entry].is_empty() {
                // Handle back-edges into entry block if any.
                let mut pred_envs: Vec<&OwnershipEnv> = Vec::new();
                if let Some(ref cur) = own_in[entry] {
                    pred_envs.push(cur);
                }
                for &p in &preds[entry] {
                    if let Some(ref pe) = own_out[p] {
                        pred_envs.push(pe);
                    }
                }
                let joined = join_ownership_envs(&pred_envs);
                if own_in[entry].as_ref() != Some(&joined) {
                    own_in[entry] = Some(joined);
                    changed = true;
                }
            }

            let Some(mut state) = own_in[bi].clone() else {
                continue;
            };
            transfer_ownership_block(&blocks[bi], &tracked, &linear_locals, &mut state);
            if own_out[bi].as_ref() != Some(&state) {
                own_out[bi] = Some(state);
                changed = true;
            }
        }
    }

    // ---- Fixpoint 2: Provenance (Escape Analysis) ----
    let mut prov_in: Vec<ProvEnv> = vec![ProvEnv::new(); n];
    let mut prov_out: Vec<ProvEnv> = vec![ProvEnv::new(); n];
    for l in &func.locals {
        if l.is_param && is_ref_or_slice_type(&l.ty) {
            prov_in[entry]
                .entry(l.id.0)
                .or_default()
                .insert(Origin::ParamRef(l.id.0));
        }
    }

    changed = true;
    while changed {
        changed = false;
        for bi in 0..n {
            if !reachable[bi] {
                continue;
            }
            let mut pred_envs: Vec<&ProvEnv> = preds[bi].iter().map(|&p| &prov_out[p]).collect();
            if bi == entry {
                pred_envs.push(&prov_in[entry]);
            }
            let joined = union_prov_envs(&pred_envs);
            if joined != prov_in[bi] {
                prov_in[bi] = joined;
                changed = true;
            }
            let mut state = prov_in[bi].clone();
            transfer_prov_block(&blocks[bi], func, module, &mut state);
            if state != prov_out[bi] {
                prov_out[bi] = state;
                changed = true;
            }
        }
    }

    // ---- Fixpoint 3: Polonius Loan Propagation ----
    let mut loan_in: Vec<LoanEnv> = vec![LoanEnv::new(); n];
    let mut loan_out: Vec<LoanEnv> = vec![LoanEnv::new(); n];

    changed = true;
    while changed {
        changed = false;
        for bi in 0..n {
            if !reachable[bi] {
                continue;
            }
            let pred_envs: Vec<&LoanEnv> = preds[bi].iter().map(|&p| &loan_out[p]).collect();
            let joined = union_loan_envs(&pred_envs);
            if joined != loan_in[bi] {
                loan_in[bi] = joined;
                changed = true;
            }
            let mut state = loan_in[bi].clone();
            transfer_loan_block(bi, &blocks[bi], func, &site_to_loan, &mut state);
            if state != loan_out[bi] {
                loan_out[bi] = state;
                changed = true;
            }
        }
    }

    // ---- Statement-level backward liveness for Polonius active-loan checks ----
    let live_after = compute_stmt_live_after(func, blocks);

    // ---- Final deterministic diagnostic pass over converged states ----
    let mut hazards: BTreeSet<DirectHazard> = BTreeSet::new();

    for bi in 0..n {
        if !reachable[bi] {
            continue;
        }
        let block = &blocks[bi];
        let bid = block.id.0;
        let mut own = own_in[bi].clone().unwrap_or_default();
        let mut prov = prov_in[bi].clone();
        let mut lenv = loan_in[bi].clone();

        for (si, stmt) in block.stmts.iter().enumerate() {
            let live_after_s = &live_after[bi][si];

            // Compute loans live strictly AFTER this statement (excluding the dest
            // being overwritten by this statement, if any).
            let dest_id = match &stmt.kind {
                MirStmtKind::Assign { dest, .. } => Some(dest.0),
                _ => None,
            };
            let mut active_loan_ids: BTreeSet<u32> = BTreeSet::new();
            for &r in live_after_s {
                if Some(r) == dest_id {
                    continue;
                }
                if let Some(ls) = lenv.get(&r) {
                    active_loan_ids.extend(ls.iter().copied());
                }
            }

            // 1. Check reads, moves, dangling derefs, escaping stores, and borrow conflicts.
            match &stmt.kind {
                MirStmtKind::Assign { dest, value } => {
                    let mut reads = Vec::new();
                    let mut moves = Vec::new();
                    collect_rvalue_reads(value, &mut reads);
                    collect_rvalue_moves(value, &mut moves);

                    // Use-after-move on reads/borrows.
                    for r in &reads {
                        if tracked.contains(&r.0) {
                            let st = own.get(&r.0).copied().unwrap_or(OwnershipState::Uninit);
                            if st.is_moved_or_maybe() {
                                let name = local_name(func, *r);
                                hazards.insert(DirectHazard {
                                    kind: OwnershipViolationKind::UseAfterMove,
                                    trigger: format!("use_after_move({name})@bb{bid}"),
                                    message: format!(
                                        "function `{}` reads or borrows `{name}` after move at bb{bid}:s{si}",
                                        func.name
                                    ),
                                });
                            }
                        }
                    }

                    // Dangling dereference of pointer whose referent was moved/dropped.
                    if let MirRValue::Deref {
                        ptr: MirValue::Local(p),
                        ..
                    } = value
                    {
                        check_dangling_ref_use(
                            func,
                            *p,
                            bid,
                            si,
                            &prov,
                            &own,
                            &tracked,
                            &mut hazards,
                        );
                    }

                    // Polonius aliasing borrow check on new Ref / AddressOf.
                    if let Some(&new_loan_id) = site_to_loan.get(&(bi, si)) {
                        let new_loan = loans[new_loan_id as usize];
                        for &act_id in &active_loan_ids {
                            let act_loan = loans[act_id as usize];
                            if new_loan.conflicts_with(&act_loan) {
                                let owner_name = local_name(func, new_loan.owner);
                                hazards.insert(DirectHazard {
                                    kind: OwnershipViolationKind::AliasingMutableBorrow,
                                    trigger: format!("aliasing_mut_borrow({owner_name})@bb{bid}"),
                                    message: format!(
                                        "function `{}` creates overlapping {} borrow of `{owner_name}` at bb{bid}:s{si} while {} borrow from bb{}:s{} is still live",
                                        func.name,
                                        if new_loan.is_mut { "mutable" } else { "shared" },
                                        if act_loan.is_mut { "mutable" } else { "shared" },
                                        act_loan.block_id,
                                        act_loan.stmt_idx
                                    ),
                                });
                            }
                        }
                    }

                    // Mutable-reference duplication check: `dest = Use(src)` where `src`
                    // carries a mutable loan AND both `src` and `dest` remain live after.
                    if let MirRValue::Use(MirValue::Local(src)) = value {
                        if live_after_s.contains(&src.0) && live_after_s.contains(&dest.0) {
                            if let Some(src_loans) = lenv.get(&src.0) {
                                for &lid in src_loans {
                                    let loan = loans[lid as usize];
                                    if loan.is_mut {
                                        let owner_name = local_name(func, loan.owner);
                                        hazards.insert(DirectHazard {
                                            kind: OwnershipViolationKind::AliasingMutableBorrow,
                                            trigger: format!(
                                                "aliasing_mut_borrow({owner_name})@bb{bid}"
                                            ),
                                            message: format!(
                                                "function `{}` aliases live mutable reference to `{owner_name}` at bb{bid}:s{si}",
                                                func.name
                                            ),
                                        });
                                    }
                                }
                            }
                        }
                    }

                    // Use-after-move & double-move on moves, plus move-while-borrowed.
                    for m in &moves {
                        if tracked.contains(&m.0) {
                            let st = own.get(&m.0).copied().unwrap_or(OwnershipState::Uninit);
                            if st.is_moved_or_maybe() {
                                let name = local_name(func, *m);
                                hazards.insert(DirectHazard {
                                    kind: OwnershipViolationKind::UseAfterMove,
                                    trigger: format!("use_after_move({name})@bb{bid}"),
                                    message: format!(
                                        "function `{}` moves `{name}` after it was already moved at bb{bid}:s{si}",
                                        func.name
                                    ),
                                });
                            }
                            for &act_id in &active_loan_ids {
                                let act_loan = loans[act_id as usize];
                                if act_loan.owner == *m {
                                    let name = local_name(func, *m);
                                    hazards.insert(DirectHazard {
                                        kind: OwnershipViolationKind::AliasingMutableBorrow,
                                        trigger: format!("move_while_borrowed({name})@bb{bid}"),
                                        message: format!(
                                            "function `{}` moves `{name}` at bb{bid}:s{si} while borrow from bb{}:s{} is still live",
                                            func.name, act_loan.block_id, act_loan.stmt_idx
                                        ),
                                    });
                                }
                            }
                            own.insert(m.0, OwnershipState::Moved);
                        }
                    }

                    // Direct mutation of a place while a borrow of that place is still live.
                    for &act_id in &active_loan_ids {
                        let act_loan = loans[act_id as usize];
                        if act_loan.owner == *dest {
                            let name = local_name(func, *dest);
                            hazards.insert(DirectHazard {
                                kind: OwnershipViolationKind::AliasingMutableBorrow,
                                trigger: format!("write_while_borrowed({name})@bb{bid}"),
                                message: format!(
                                    "function `{}` mutates `{name}` at bb{bid}:s{si} while borrow from bb{}:s{} is still live",
                                    func.name, act_loan.block_id, act_loan.stmt_idx
                                ),
                            });
                        }
                    }

                    // Overwriting a live #[linear] local without consuming it is a leak.
                    if linear_locals.contains(&dest.0) {
                        let st = own.get(&dest.0).copied().unwrap_or(OwnershipState::Uninit);
                        if st.is_live_or_maybe() {
                            let name = local_name(func, *dest);
                            hazards.insert(DirectHazard {
                                kind: OwnershipViolationKind::LinearResourceLeak,
                                trigger: format!("linear_overwrite_leak({name})@bb{bid}"),
                                message: format!(
                                    "function `{}` overwrites unconsumed #[linear] local `{name}` at bb{bid}:s{si}",
                                    func.name
                                ),
                            });
                        }
                    }
                    if tracked.contains(&dest.0) {
                        own.insert(dest.0, OwnershipState::Live);
                    }

                    // Update provenance & loan maps for dest.
                    let new_prov = eval_rvalue_provenance(value, Some(*dest), func, module, &prov);
                    if new_prov.is_empty() {
                        prov.remove(&dest.0);
                    } else {
                        prov.insert(dest.0, new_prov);
                    }
                    update_loan_for_assign(bi, si, *dest, value, func, &site_to_loan, &mut lenv);
                }

                MirStmtKind::DerefAssign { ptr, value }
                | MirStmtKind::FieldDerefAssign { ptr, value, .. } => {
                    check_dangling_ref_use(
                        func,
                        *ptr,
                        bid,
                        si,
                        &prov,
                        &own,
                        &tracked,
                        &mut hazards,
                    );
                    // Escape check: storing a LocalStack ref into a ParamRef/GlobalStatic pointer.
                    let ptr_escapes = prov.get(&ptr.0).is_some_and(|ps| {
                        ps.iter()
                            .any(|o| matches!(o, Origin::ParamRef(_) | Origin::GlobalStatic))
                    });
                    if ptr_escapes {
                        let val_prov = eval_rvalue_provenance(value, None, func, module, &prov);
                        for o in val_prov {
                            if let Origin::LocalStack(owner_id) = o {
                                let owner_name = local_name(func, LocalId(owner_id));
                                hazards.insert(DirectHazard {
                                    kind: OwnershipViolationKind::DanglingEscape,
                                    trigger: format!("dangling_store({owner_name})@bb{bid}"),
                                    message: format!(
                                        "function `{}` stores reference to stack local `{owner_name}` through escaping pointer at bb{bid}:s{si}",
                                        func.name
                                    ),
                                });
                            }
                        }
                    }
                    check_rvalue_moves_and_reads(
                        func,
                        value,
                        bid,
                        si,
                        &tracked,
                        &mut own,
                        &mut hazards,
                    );
                }

                MirStmtKind::GlobalStore { name: gname, value } => {
                    let val_prov = eval_rvalue_provenance(value, None, func, module, &prov);
                    for o in val_prov {
                        if let Origin::LocalStack(owner_id) = o {
                            let owner_name = local_name(func, LocalId(owner_id));
                            hazards.insert(DirectHazard {
                                kind: OwnershipViolationKind::DanglingEscape,
                                trigger: format!("dangling_global_store({owner_name})@bb{bid}"),
                                message: format!(
                                    "function `{}` stores reference to stack local `{owner_name}` into global `{gname}` at bb{bid}:s{si}",
                                    func.name
                                ),
                            });
                        }
                    }
                    check_rvalue_moves_and_reads(
                        func,
                        value,
                        bid,
                        si,
                        &tracked,
                        &mut own,
                        &mut hazards,
                    );
                }

                MirStmtKind::FieldAssign { base, value, .. } => {
                    if tracked.contains(&base.0) {
                        let st = own.get(&base.0).copied().unwrap_or(OwnershipState::Uninit);
                        if st.is_moved_or_maybe() {
                            let name = local_name(func, *base);
                            hazards.insert(DirectHazard {
                                kind: OwnershipViolationKind::UseAfterMove,
                                trigger: format!("use_after_move({name})@bb{bid}"),
                                message: format!(
                                    "function `{}` mutates field of moved local `{name}` at bb{bid}:s{si}",
                                    func.name
                                ),
                            });
                        }
                    }
                    for &act_id in &active_loan_ids {
                        let act_loan = loans[act_id as usize];
                        if act_loan.owner == *base {
                            let name = local_name(func, *base);
                            hazards.insert(DirectHazard {
                                kind: OwnershipViolationKind::AliasingMutableBorrow,
                                trigger: format!("write_while_borrowed({name})@bb{bid}"),
                                message: format!(
                                    "function `{}` mutates field of `{name}` at bb{bid}:s{si} while borrow from bb{}:s{} is still live",
                                    func.name, act_loan.block_id, act_loan.stmt_idx
                                ),
                            });
                        }
                    }
                    check_rvalue_moves_and_reads(
                        func,
                        value,
                        bid,
                        si,
                        &tracked,
                        &mut own,
                        &mut hazards,
                    );
                }

                MirStmtKind::IndexStore {
                    base, index, value, ..
                } => {
                    for v in [base, index] {
                        if let MirValue::Local(l) = v {
                            if tracked.contains(&l.0) {
                                let st = own.get(&l.0).copied().unwrap_or(OwnershipState::Uninit);
                                if st.is_moved_or_maybe() {
                                    let name = local_name(func, *l);
                                    hazards.insert(DirectHazard {
                                        kind: OwnershipViolationKind::UseAfterMove,
                                        trigger: format!("use_after_move({name})@bb{bid}"),
                                        message: format!(
                                            "function `{}` uses moved local `{name}` in index store at bb{bid}:s{si}",
                                            func.name
                                        ),
                                    });
                                }
                            }
                        }
                    }
                    check_rvalue_moves_and_reads(
                        func,
                        value,
                        bid,
                        si,
                        &tracked,
                        &mut own,
                        &mut hazards,
                    );
                }

                MirStmtKind::StorageDead(l) => {
                    if linear_locals.contains(&l.0) {
                        let st = own.get(&l.0).copied().unwrap_or(OwnershipState::Uninit);
                        if st.is_live_or_maybe() {
                            let name = local_name(func, *l);
                            hazards.insert(DirectHazard {
                                kind: OwnershipViolationKind::LinearResourceLeak,
                                trigger: format!("linear_leak({name})@bb{bid}"),
                                message: format!(
                                    "function `{}` drops unconsumed #[linear] local `{name}` at StorageDead in bb{bid}:s{si}",
                                    func.name
                                ),
                            });
                        }
                    }
                    if tracked.contains(&l.0) {
                        own.insert(l.0, OwnershipState::Uninit);
                    }
                }

                MirStmtKind::StorageLive(_) | MirStmtKind::Nop | MirStmtKind::WorkgroupBarrier => {}
            }
        }

        // 2. Check terminator.
        match &block.terminator {
            Some(MirTerminator::Call {
                func: callee,
                args,
                dest,
                ..
            }) => {
                let borrows_only = is_borrowing_runtime_call(callee);
                // Check for aliasing mutable borrows passed simultaneously to a single call.
                let mut call_loans: Vec<LoanInfo> = Vec::new();
                for arg in args {
                    if let MirValue::Local(l) = arg {
                        check_dangling_ref_use(
                            func,
                            *l,
                            bid,
                            block.stmts.len(),
                            &prov,
                            &own,
                            &tracked,
                            &mut hazards,
                        );
                        if let Some(ls) = lenv.get(&l.0) {
                            for &lid in ls {
                                let li = loans[lid as usize];
                                for prev in &call_loans {
                                    if li.conflicts_with(prev) {
                                        let owner_name = local_name(func, li.owner);
                                        hazards.insert(DirectHazard {
                                            kind: OwnershipViolationKind::AliasingMutableBorrow,
                                            trigger: format!(
                                                "aliasing_mut_borrow({owner_name})@bb{bid}"
                                            ),
                                            message: format!(
                                                "function `{}` passes overlapping borrows of `{owner_name}` to call at bb{bid}",
                                                func.name
                                            ),
                                        });
                                    }
                                }
                                call_loans.push(li);
                            }
                        }
                        if tracked.contains(&l.0) {
                            let st = own.get(&l.0).copied().unwrap_or(OwnershipState::Uninit);
                            if st.is_moved_or_maybe() {
                                let name = local_name(func, *l);
                                hazards.insert(DirectHazard {
                                    kind: OwnershipViolationKind::UseAfterMove,
                                    trigger: format!("use_after_move({name})@bb{bid}"),
                                    message: format!(
                                        "function `{}` passes moved local `{name}` to call at bb{bid}",
                                        func.name
                                    ),
                                });
                            }
                            if !borrows_only || linear_locals.contains(&l.0) {
                                own.insert(l.0, OwnershipState::Moved);
                            }
                        }
                    }
                }
                if let Some(d) = dest {
                    if linear_locals.contains(&d.0) {
                        let st = own.get(&d.0).copied().unwrap_or(OwnershipState::Uninit);
                        if st.is_live_or_maybe() {
                            let name = local_name(func, *d);
                            hazards.insert(DirectHazard {
                                kind: OwnershipViolationKind::LinearResourceLeak,
                                trigger: format!("linear_overwrite_leak({name})@bb{bid}"),
                                message: format!(
                                    "function `{}` overwrites unconsumed #[linear] local `{name}` with call result at bb{bid}",
                                    func.name
                                ),
                            });
                        }
                    }
                    if tracked.contains(&d.0) {
                        own.insert(d.0, OwnershipState::Live);
                    }
                }
            }

            Some(MirTerminator::Return(opt_val)) => {
                if let Some(MirValue::Local(ret)) = opt_val {
                    // Check return of moved value.
                    if tracked.contains(&ret.0) {
                        let st = own.get(&ret.0).copied().unwrap_or(OwnershipState::Uninit);
                        if st.is_moved_or_maybe() {
                            let name = local_name(func, *ret);
                            hazards.insert(DirectHazard {
                                kind: OwnershipViolationKind::UseAfterMove,
                                trigger: format!("use_after_move({name})@bb{bid}"),
                                message: format!(
                                    "function `{}` returns moved local `{name}` at bb{bid}",
                                    func.name
                                ),
                            });
                        }
                        own.insert(ret.0, OwnershipState::Moved);
                    }
                    // Check return of dangling reference/slice to local stack place.
                    if let Some(ps) = prov.get(&ret.0) {
                        for o in ps {
                            if let Origin::LocalStack(owner_id) = o {
                                let owner_name = local_name(func, LocalId(*owner_id));
                                let ret_name = local_name(func, *ret);
                                hazards.insert(DirectHazard {
                                    kind: OwnershipViolationKind::DanglingEscape,
                                    trigger: format!(
                                        "dangling_escape({ret_name}->{owner_name})@bb{bid}"
                                    ),
                                    message: format!(
                                        "function `{}` returns reference/slice `{ret_name}` pointing to function-local `{owner_name}` at bb{bid}",
                                        func.name
                                    ),
                                });
                            }
                        }
                    }
                }
                // Strict #[linear] exit conservation: every linear local must be consumed.
                for &lid in &linear_locals {
                    let st = own.get(&lid).copied().unwrap_or(OwnershipState::Uninit);
                    if st.is_live_or_maybe() {
                        let name = local_name(func, LocalId(lid));
                        hazards.insert(DirectHazard {
                            kind: OwnershipViolationKind::LinearResourceLeak,
                            trigger: format!("linear_leak({name})@bb{bid}"),
                            message: format!(
                                "function `{}` exits at bb{bid} without consuming #[linear] local `{name}` (state: {st:?})",
                                func.name
                            ),
                        });
                    }
                }
            }

            Some(MirTerminator::Drop { place, .. }) => {
                if place.projections.is_empty() && tracked.contains(&place.local.0) {
                    let st = own
                        .get(&place.local.0)
                        .copied()
                        .unwrap_or(OwnershipState::Uninit);
                    if st.is_moved_or_maybe() {
                        let name = local_name(func, place.local);
                        hazards.insert(DirectHazard {
                            kind: OwnershipViolationKind::UseAfterMove,
                            trigger: format!("double_drop({name})@bb{bid}"),
                            message: format!(
                                "function `{}` drops already-moved local `{name}` at bb{bid}",
                                func.name
                            ),
                        });
                    }
                    own.insert(place.local.0, OwnershipState::Moved);
                }
            }

            Some(MirTerminator::If { cond, .. }) | Some(MirTerminator::Assert { cond, .. }) => {
                if let MirValue::Local(l) = cond {
                    if tracked.contains(&l.0)
                        && own
                            .get(&l.0)
                            .copied()
                            .unwrap_or(OwnershipState::Uninit)
                            .is_moved_or_maybe()
                    {
                        let name = local_name(func, *l);
                        hazards.insert(DirectHazard {
                            kind: OwnershipViolationKind::UseAfterMove,
                            trigger: format!("use_after_move({name})@bb{bid}"),
                            message: format!(
                                "function `{}` reads moved local `{name}` in branch condition at bb{bid}",
                                func.name
                            ),
                        });
                    }
                }
            }

            Some(MirTerminator::Switch {
                value: MirValue::Local(l),
                ..
            }) => {
                if tracked.contains(&l.0)
                    && own
                        .get(&l.0)
                        .copied()
                        .unwrap_or(OwnershipState::Uninit)
                        .is_moved_or_maybe()
                {
                    let name = local_name(func, *l);
                    hazards.insert(DirectHazard {
                        kind: OwnershipViolationKind::UseAfterMove,
                        trigger: format!("use_after_move({name})@bb{bid}"),
                        message: format!(
                            "function `{}` switches on moved local `{name}` at bb{bid}",
                            func.name
                        ),
                    });
                }
            }

            _ => {}
        }
    }

    hazards.into_iter().collect()
}

fn check_dangling_ref_use(
    func: &MirFunction,
    ref_local: LocalId,
    bid: u32,
    si: usize,
    prov: &ProvEnv,
    own: &OwnershipEnv,
    tracked: &BTreeSet<u32>,
    hazards: &mut BTreeSet<DirectHazard>,
) {
    if let Some(origins) = prov.get(&ref_local.0) {
        for o in origins {
            if let Origin::LocalStack(owner_id) = o {
                if tracked.contains(owner_id) {
                    let st = own.get(owner_id).copied().unwrap_or(OwnershipState::Uninit);
                    if st.is_moved_or_maybe() || st == OwnershipState::Uninit {
                        let ref_name = local_name(func, ref_local);
                        let owner_name = local_name(func, LocalId(*owner_id));
                        hazards.insert(DirectHazard {
                            kind: OwnershipViolationKind::DanglingEscape,
                            trigger: format!("dangling_use({ref_name}->{owner_name})@bb{bid}"),
                            message: format!(
                                "function `{}` uses reference `{ref_name}` at bb{bid}:s{si} after owner `{owner_name}` was moved or dropped",
                                func.name
                            ),
                        });
                    }
                }
            }
        }
    }
}

fn check_rvalue_moves_and_reads(
    func: &MirFunction,
    value: &MirRValue,
    bid: u32,
    si: usize,
    tracked: &BTreeSet<u32>,
    own: &mut OwnershipEnv,
    hazards: &mut BTreeSet<DirectHazard>,
) {
    let mut reads = Vec::new();
    let mut moves = Vec::new();
    collect_rvalue_reads(value, &mut reads);
    collect_rvalue_moves(value, &mut moves);
    for r in reads {
        if tracked.contains(&r.0)
            && own
                .get(&r.0)
                .copied()
                .unwrap_or(OwnershipState::Uninit)
                .is_moved_or_maybe()
        {
            let name = local_name(func, r);
            hazards.insert(DirectHazard {
                kind: OwnershipViolationKind::UseAfterMove,
                trigger: format!("use_after_move({name})@bb{bid}"),
                message: format!(
                    "function `{}` reads moved local `{name}` at bb{bid}:s{si}",
                    func.name
                ),
            });
        }
    }
    for m in moves {
        if tracked.contains(&m.0) {
            if own
                .get(&m.0)
                .copied()
                .unwrap_or(OwnershipState::Uninit)
                .is_moved_or_maybe()
            {
                let name = local_name(func, m);
                hazards.insert(DirectHazard {
                    kind: OwnershipViolationKind::UseAfterMove,
                    trigger: format!("use_after_move({name})@bb{bid}"),
                    message: format!(
                        "function `{}` moves already-moved local `{name}` at bb{bid}:s{si}",
                        func.name
                    ),
                });
            }
            own.insert(m.0, OwnershipState::Moved);
        }
    }
}

fn transfer_ownership_block(
    block: &MirBlock,
    tracked: &BTreeSet<u32>,
    linear_locals: &BTreeSet<u32>,
    state: &mut OwnershipEnv,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            MirStmtKind::Assign { dest, value } => {
                let mut moves = Vec::new();
                collect_rvalue_moves(value, &mut moves);
                for m in moves {
                    if tracked.contains(&m.0) {
                        state.insert(m.0, OwnershipState::Moved);
                    }
                }
                if tracked.contains(&dest.0) {
                    state.insert(dest.0, OwnershipState::Live);
                }
            }
            MirStmtKind::DerefAssign { value, .. }
            | MirStmtKind::FieldDerefAssign { value, .. }
            | MirStmtKind::FieldAssign { value, .. }
            | MirStmtKind::IndexStore { value, .. }
            | MirStmtKind::GlobalStore { value, .. } => {
                let mut moves = Vec::new();
                collect_rvalue_moves(value, &mut moves);
                for m in moves {
                    if tracked.contains(&m.0) {
                        state.insert(m.0, OwnershipState::Moved);
                    }
                }
            }
            MirStmtKind::StorageDead(l) => {
                if tracked.contains(&l.0) {
                    state.insert(l.0, OwnershipState::Uninit);
                }
            }
            MirStmtKind::StorageLive(_) | MirStmtKind::Nop | MirStmtKind::WorkgroupBarrier => {}
        }
    }
    match &block.terminator {
        Some(MirTerminator::Call {
            func: callee,
            args,
            dest,
            ..
        }) => {
            let borrows_only = is_borrowing_runtime_call(callee);
            for arg in args {
                if let MirValue::Local(l) = arg {
                    if tracked.contains(&l.0) && (!borrows_only || linear_locals.contains(&l.0)) {
                        state.insert(l.0, OwnershipState::Moved);
                    }
                }
            }
            if let Some(d) = dest {
                if tracked.contains(&d.0) {
                    state.insert(d.0, OwnershipState::Live);
                }
            }
        }
        Some(MirTerminator::Return(Some(MirValue::Local(l)))) => {
            if tracked.contains(&l.0) {
                state.insert(l.0, OwnershipState::Moved);
            }
        }
        Some(MirTerminator::Drop { place, .. }) => {
            if place.projections.is_empty() && tracked.contains(&place.local.0) {
                state.insert(place.local.0, OwnershipState::Moved);
            }
        }
        _ => {}
    }
}

fn transfer_prov_block(
    block: &MirBlock,
    func: &MirFunction,
    module: &MirModule,
    prov: &mut ProvEnv,
) {
    for stmt in &block.stmts {
        if let MirStmtKind::Assign { dest, value } = &stmt.kind {
            let p = eval_rvalue_provenance(value, Some(*dest), func, module, prov);
            if p.is_empty() {
                prov.remove(&dest.0);
            } else {
                prov.insert(dest.0, p);
            }
        }
    }
    if let Some(MirTerminator::Call {
        args,
        dest: Some(d),
        ..
    }) = &block.terminator
    {
        if local_type(func, *d).is_some_and(is_ref_or_slice_type) {
            let mut combined = BTreeSet::new();
            for arg in args {
                if let MirValue::Local(l) = arg {
                    if let Some(ap) = prov.get(&l.0) {
                        combined.extend(ap.iter().copied());
                    } else if local_type(func, *l).is_some_and(|ty| {
                        is_owned_type(ty, module) || matches!(ty, MirType::Array(..))
                    }) {
                        combined.insert(Origin::LocalStack(l.0));
                    }
                }
            }
            if combined.is_empty() {
                prov.remove(&d.0);
            } else {
                prov.insert(d.0, combined);
            }
        }
    }
}

fn update_loan_for_assign(
    bi: usize,
    si: usize,
    dest: LocalId,
    value: &MirRValue,
    func: &MirFunction,
    site_to_loan: &BTreeMap<(usize, usize), u32>,
    lenv: &mut LoanEnv,
) {
    if let Some(&lid) = site_to_loan.get(&(bi, si)) {
        lenv.insert(dest.0, BTreeSet::from([lid]));
        return;
    }
    let mut next = BTreeSet::new();
    match value {
        MirRValue::Ref { place, .. } | MirRValue::AddressOf { place, .. } => {
            if matches!(place.projections.first(), Some(PlaceProjection::Deref)) {
                if let Some(ls) = lenv.get(&place.local.0) {
                    next.extend(ls.iter().copied());
                }
            }
        }
        MirRValue::Use(MirValue::Local(src))
        | MirRValue::Cast {
            value: MirValue::Local(src),
            ..
        } => {
            if let Some(ls) = lenv.get(&src.0) {
                next.extend(ls.iter().copied());
            }
        }
        MirRValue::Aggregate { operands, .. } => {
            for op in operands {
                if let MirValue::Local(l) = op {
                    if let Some(ls) = lenv.get(&l.0) {
                        next.extend(ls.iter().copied());
                    }
                }
            }
        }
        MirRValue::FieldAccess {
            base: MirValue::Local(src),
            ..
        }
        | MirRValue::IndexAccess {
            base: MirValue::Local(src),
            ..
        }
        | MirRValue::VariantField {
            base: MirValue::Local(src),
            ..
        } => {
            if local_type(func, dest).is_some_and(is_ref_or_slice_type) {
                if let Some(ls) = lenv.get(&src.0) {
                    next.extend(ls.iter().copied());
                }
            }
        }
        _ => {}
    }
    if next.is_empty() {
        lenv.remove(&dest.0);
    } else {
        lenv.insert(dest.0, next);
    }
}

fn transfer_loan_block(
    bi: usize,
    block: &MirBlock,
    func: &MirFunction,
    site_to_loan: &BTreeMap<(usize, usize), u32>,
    lenv: &mut LoanEnv,
) {
    for (si, stmt) in block.stmts.iter().enumerate() {
        if let MirStmtKind::Assign { dest, value } = &stmt.kind {
            update_loan_for_assign(bi, si, *dest, value, func, site_to_loan, lenv);
        }
    }
    if let Some(MirTerminator::Call {
        args,
        dest: Some(d),
        ..
    }) = &block.terminator
    {
        if local_type(func, *d).is_some_and(is_ref_or_slice_type) {
            let mut combined = BTreeSet::new();
            for arg in args {
                if let MirValue::Local(l) = arg {
                    if let Some(ls) = lenv.get(&l.0) {
                        combined.extend(ls.iter().copied());
                    }
                }
            }
            if combined.is_empty() {
                lenv.remove(&d.0);
            } else {
                lenv.insert(d.0, combined);
            }
        }
    }
}

// ============================================================================
// MODULE-LEVEL ENTRY POINT & REVERSE CALL-GRAPH PROPAGATION
// ============================================================================

/// Run Pillar 6 compile-time CFG ownership, escape, borrow, and strict-linear
/// verification over every function in `module` and seal `buildlang.ownership-audit/v1`.
pub fn audit_mir_ownership_safety(
    module: &MirModule,
    module_label: &str,
) -> Result<OwnershipManifest, String> {
    let defined_names: BTreeSet<String> = module
        .functions
        .iter()
        .filter(|f| f.blocks.is_some())
        .map(|f| f.name.to_string())
        .collect();

    let mut callees_by_fn: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut rev_callers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut direct_by_fn: BTreeMap<String, Vec<DirectHazard>> = BTreeMap::new();

    for name in &defined_names {
        callees_by_fn.insert(name.clone(), BTreeSet::new());
        rev_callers.insert(name.clone(), BTreeSet::new());
    }

    for func in &module.functions {
        let Some(blocks) = &func.blocks else {
            continue;
        };
        let fname = func.name.to_string();
        let reachable = reachable_blocks(blocks);
        for (bi, block) in blocks.iter().enumerate() {
            if !reachable[bi] {
                continue;
            }
            if let Some(MirTerminator::Call { func: callee, .. }) = &block.terminator {
                if let Some(cname) = callee_name(callee) {
                    if defined_names.contains(cname) {
                        callees_by_fn
                            .entry(fname.clone())
                            .or_default()
                            .insert(cname.to_string());
                        rev_callers
                            .entry(cname.to_string())
                            .or_default()
                            .insert(fname.clone());
                    }
                }
            }
        }
        let hazards = analyze_function_direct(func, module);
        direct_by_fn.insert(fname, hazards);
    }

    // Reverse-call-graph BFS for shortest canonical call-chain witnesses.
    let mut violations: Vec<OwnershipViolation> = Vec::new();
    let mut transitive_kinds_by_fn: BTreeMap<String, BTreeSet<OwnershipViolationKind>> =
        BTreeMap::new();
    for name in &defined_names {
        transitive_kinds_by_fn.insert(name.clone(), BTreeSet::new());
    }

    for (origin_fn, hazards) in &direct_by_fn {
        for h in hazards {
            let mut visited: BTreeSet<String> = BTreeSet::from([origin_fn.clone()]);
            let mut queue: VecDeque<(String, Vec<String>)> =
                VecDeque::from([(origin_fn.clone(), vec![origin_fn.clone()])]);

            while let Some((cur, rev_path)) = queue.pop_front() {
                let mut chain = rev_path.clone();
                chain.reverse();
                transitive_kinds_by_fn
                    .entry(cur.clone())
                    .or_default()
                    .insert(h.kind);

                let msg = if cur == *origin_fn {
                    h.message.clone()
                } else {
                    format!(
                        "function `{cur}` transitively reaches ownership violation in `{origin_fn}`: {}",
                        h.message
                    )
                };
                violations.push(OwnershipViolation {
                    function: cur.clone(),
                    kind: h.kind,
                    call_chain: chain,
                    trigger: h.trigger.clone(),
                    message: msg,
                });

                if let Some(callers) = rev_callers.get(&cur) {
                    for caller in callers {
                        if visited.insert(caller.clone()) {
                            let mut next_path = rev_path.clone();
                            next_path.push(caller.clone());
                            queue.push_back((caller.clone(), next_path));
                        }
                    }
                }
            }
        }
    }

    violations.sort_by(|a, b| {
        (&a.function, a.kind, &a.trigger, &a.call_chain, &a.message).cmp(&(
            &b.function,
            b.kind,
            &b.trigger,
            &b.call_chain,
            &b.message,
        ))
    });
    violations.dedup();

    let mut functions: Vec<FunctionOwnershipRecord> = Vec::with_capacity(defined_names.len());
    let mut clean_function_count = 0usize;
    for name in &defined_names {
        let direct_kinds: Vec<OwnershipViolationKind> = direct_by_fn
            .get(name)
            .map(|hs| {
                let set: BTreeSet<_> = hs.iter().map(|h| h.kind).collect();
                set.into_iter().collect()
            })
            .unwrap_or_default();
        let transitive_kinds: Vec<OwnershipViolationKind> = transitive_kinds_by_fn
            .get(name)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let memory_safe = transitive_kinds.is_empty();
        if memory_safe {
            clean_function_count += 1;
        }
        let callees = callees_by_fn
            .get(name)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        functions.push(FunctionOwnershipRecord {
            name: name.clone(),
            memory_safe,
            direct_hazards: direct_kinds,
            transitive_hazards: transitive_kinds,
            callees,
        });
    }

    let function_count = functions.len();
    let violation_count = violations.len();
    let passed = violation_count == 0;

    let mut manifest = OwnershipManifest {
        schema: OWNERSHIP_MANIFEST_SCHEMA.to_string(),
        module: module_label.to_string(),
        ownership_safe: passed,
        function_count,
        clean_function_count,
        violation_count,
        passed,
        functions,
        violations,
        manifest_sha256: String::new(),
    };
    manifest.manifest_sha256 = compute_ownership_manifest_sha256(&manifest)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::ir::{BlockId, MirConst, MirFnSig, MirLocal, MirStmt};
    use std::sync::Arc;

    fn linear_local(id: u32, name: &str) -> MirLocal {
        let mut l = MirLocal::named(LocalId(id), name, MirType::Struct(Arc::from("Token")));
        l.annotations.push(Arc::from("linear"));
        l
    }

    #[test]
    fn polonius_sequential_mut_borrows_pass() {
        let mut m = MirModule::new("seq_borrows");
        let mut f = MirFunction::new("ok", MirFnSig::new(vec![], MirType::i64()));
        f.add_local(MirLocal::named(LocalId(0), "x", MirType::i64()));
        f.add_local(MirLocal::named(
            LocalId(1),
            "r1",
            MirType::Ptr(Box::new(MirType::i64())),
        ));
        f.add_local(MirLocal::named(
            LocalId(2),
            "r2",
            MirType::Ptr(Box::new(MirType::i64())),
        ));
        let mut bb = MirBlock::new(BlockId(0));
        bb.push_stmt(MirStmt::assign(
            LocalId(0),
            MirRValue::Use(MirValue::Const(MirConst::Int(10, MirType::i64()))),
        ));
        bb.push_stmt(MirStmt::assign(
            LocalId(1),
            MirRValue::Ref {
                is_mut: true,
                place: MirPlace::local(LocalId(0)),
            },
        ));
        bb.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
            ptr: LocalId(1),
            value: MirRValue::Use(MirValue::Const(MirConst::Int(20, MirType::i64()))),
        }));
        // r1 is dead here -> r2 does not conflict!
        bb.push_stmt(MirStmt::assign(
            LocalId(2),
            MirRValue::Ref {
                is_mut: true,
                place: MirPlace::local(LocalId(0)),
            },
        ));
        bb.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
            ptr: LocalId(2),
            value: MirRValue::Use(MirValue::Const(MirConst::Int(30, MirType::i64()))),
        }));
        bb.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(0)))));
        f.add_block(bb);
        m.add_function(f);

        let res = audit_mir_ownership_safety(&m, "seq_borrows.bld").unwrap();
        assert!(res.passed, "expected pass, got {:?}", res.violations);
    }

    #[test]
    fn overlapping_mut_borrows_rejected() {
        let mut m = MirModule::new("overlap_borrows");
        let mut f = MirFunction::new("bad", MirFnSig::new(vec![], MirType::i64()));
        f.add_local(MirLocal::named(LocalId(0), "x", MirType::i64()));
        f.add_local(MirLocal::named(
            LocalId(1),
            "r1",
            MirType::Ptr(Box::new(MirType::i64())),
        ));
        f.add_local(MirLocal::named(
            LocalId(2),
            "r2",
            MirType::Ptr(Box::new(MirType::i64())),
        ));
        let mut bb = MirBlock::new(BlockId(0));
        bb.push_stmt(MirStmt::assign(
            LocalId(0),
            MirRValue::Use(MirValue::Const(MirConst::Int(10, MirType::i64()))),
        ));
        bb.push_stmt(MirStmt::assign(
            LocalId(1),
            MirRValue::Ref {
                is_mut: true,
                place: MirPlace::local(LocalId(0)),
            },
        ));
        bb.push_stmt(MirStmt::assign(
            LocalId(2),
            MirRValue::Ref {
                is_mut: true,
                place: MirPlace::local(LocalId(0)),
            },
        ));
        // Both r1 and r2 are live at the second Ref!
        bb.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
            ptr: LocalId(1),
            value: MirRValue::Use(MirValue::Const(MirConst::Int(20, MirType::i64()))),
        }));
        bb.push_stmt(MirStmt::new(MirStmtKind::DerefAssign {
            ptr: LocalId(2),
            value: MirRValue::Use(MirValue::Const(MirConst::Int(30, MirType::i64()))),
        }));
        bb.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(0)))));
        f.add_block(bb);
        m.add_function(f);

        let res = audit_mir_ownership_safety(&m, "overlap_borrows.bld").unwrap();
        assert!(!res.passed);
        assert!(res
            .violations
            .iter()
            .any(|v| v.kind == OwnershipViolationKind::AliasingMutableBorrow));
    }

    #[test]
    fn linear_leak_on_one_branch_rejected() {
        let mut m = MirModule::new("lin_leak");
        let mut f = MirFunction::new("bad_lin", MirFnSig::new(vec![MirType::Bool], MirType::Void));
        let mut p0 = MirLocal::named(LocalId(0), "cond", MirType::Bool);
        p0.is_param = true;
        f.add_local(p0);
        let mut tok = linear_local(1, "tok");
        tok.is_param = true;
        f.add_local(tok);

        let mut b0 = MirBlock::new(BlockId(0));
        b0.set_terminator(MirTerminator::If {
            cond: MirValue::Local(LocalId(0)),
            then_block: BlockId(1),
            else_block: BlockId(2),
        });
        let mut b1 = MirBlock::new(BlockId(1));
        b1.set_terminator(MirTerminator::Call {
            func: MirValue::Function(Arc::from("consume")),
            args: vec![MirValue::Local(LocalId(1))],
            dest: None,
            target: Some(BlockId(2)),
            unwind: None,
        });
        let mut b2 = MirBlock::new(BlockId(2));
        b2.set_terminator(MirTerminator::Return(None));
        f.add_block(b0);
        f.add_block(b1);
        f.add_block(b2);
        m.add_function(f);

        let res = audit_mir_ownership_safety(&m, "lin_leak.bld").unwrap();
        assert!(!res.passed);
        assert!(res
            .violations
            .iter()
            .any(|v| v.kind == OwnershipViolationKind::LinearResourceLeak));
    }
}
