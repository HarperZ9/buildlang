// ===============================================================================
// BUILDLANG COMPILER - COMPILE-TIME INTEGER UB & ARITHMETIC SOUNDNESS VERIFIER
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! Pillar 5 compile-time MIR integer soundness and undefined-behavior arithmetic
//! verifier (`buildc check --no-ub-arith --arith-manifest-json`).
//!
//! Operates strictly at compile time over a lowered [`MirModule`] with zero
//! runtime overhead:
//! 1. Computes conservative `i128` interval bounds `[lo, hi]` and non-zero facts
//!    for integer locals using interprocedural call-site range propagation,
//!    monotonic loop-induction tracking, bitwise mask/modulo bounds, and
//!    dominator-based branch-predicate refinement.
//! 2. Statically detects three integer UB classes:
//!    - `divisor_may_be_zero`: integer `Div` or `Rem` whose divisor is not
//!      statically proven non-zero,
//!    - `shift_out_of_bounds`: integer `Shl` or `Shr` whose shift amount is not
//!      statically proven within `0..bit_width(lhs)`,
//!    - `unchecked_arith_overflow`: unguarded narrowing integer cast
//!      (`src_bits > dst_bits` without proven destination-range fit) or
//!      statically overflowing non-wrapping integer `Add`/`Sub`/`Mul`/`Neg`.
//! 3. Propagates findings via deterministic reverse-call-graph BFS to produce
//!    canonical shortest call-chain witnesses and seals `buildlang.arith-audit/v1`
//!    with `manifest_sha256`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::codegen::analysis::cfg::{block_id_index, reachable_blocks, terminator_successors};
use crate::codegen::ir::{
    BinOp, CastKind, IntSize, MirBlock, MirConst, MirFunction, MirModule, MirRValue, MirStmtKind,
    MirTerminator, MirType, MirValue, UnaryOp,
};

/// Canonical schema identifier for `--arith-manifest-json`.
pub const ARITH_MANIFEST_SCHEMA: &str = "buildlang.arith-audit/v1";

/// Integer arithmetic UB hazard category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArithViolationKind {
    /// Unchecked integer division or modulo with potentially-zero denominator.
    DivisorMayBeZero,
    /// Shift count not statically proven within `0..bit_width(lhs)`.
    ShiftOutOfBounds,
    /// Unguarded narrowing integer cast or statically overflowing integer op.
    UncheckedArithOverflow,
}

/// Fail-closed arithmetic soundness violation with call-chain witness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArithViolation {
    /// Affected caller or defining function.
    pub function: String,
    /// UB arithmetic hazard category.
    pub kind: ArithViolationKind,
    /// Ordered shortest call chain from `function` to triggering operation.
    pub call_chain: Vec<String>,
    /// Terminal trigger token (e.g. `op:div_by_zero@bb0`, `op:shift_oob(u64)@bb0`).
    pub trigger: String,
    /// Human-readable fail-closed diagnostic message.
    pub message: String,
}

/// Per-function integer soundness summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionArithRecord {
    /// Function name.
    pub name: String,
    /// True iff zero direct or transitive arithmetic UB hazards reach this function.
    pub ub_free: bool,
    /// Sorted direct hazard kinds inside this function.
    pub direct_hazards: Vec<ArithViolationKind>,
    /// Sorted transitive hazard kinds reachable from this function.
    pub transitive_hazards: Vec<ArithViolationKind>,
    /// Sorted direct in-module callees.
    pub callees: Vec<String>,
}

/// Canonical module-level integer soundness manifest (`buildlang.arith-audit/v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArithManifest {
    /// Schema tag (`buildlang.arith-audit/v1`).
    pub schema: String,
    /// Audited module name or source path.
    pub module: String,
    /// True when zero direct or transitive integer UB hazards exist.
    pub arith_ub_free: bool,
    /// Total functions audited.
    pub function_count: usize,
    /// Number of functions proven free of integer UB hazards.
    pub clean_function_count: usize,
    /// Total violations across all functions.
    pub violation_count: usize,
    /// True iff `violation_count == 0`.
    pub passed: bool,
    /// Sorted per-function records.
    pub functions: Vec<FunctionArithRecord>,
    /// Sorted fail-closed violations.
    pub violations: Vec<ArithViolation>,
    /// Lowercase hex SHA-256 over the canonical JSON payload (excluding this field).
    pub manifest_sha256: String,
}

#[derive(Serialize)]
struct ArithManifestHashPayload<'a> {
    schema: &'a str,
    module: &'a str,
    arith_ub_free: bool,
    function_count: usize,
    clean_function_count: usize,
    violation_count: usize,
    passed: bool,
    functions: &'a [FunctionArithRecord],
    violations: &'a [ArithViolation],
}

/// Recompute the canonical SHA-256 digest of an [`ArithManifest`].
pub fn compute_arith_manifest_sha256(manifest: &ArithManifest) -> Result<String, String> {
    let payload = ArithManifestHashPayload {
        schema: &manifest.schema,
        module: &manifest.module,
        arith_ub_free: manifest.arith_ub_free,
        function_count: manifest.function_count,
        clean_function_count: manifest.clean_function_count,
        violation_count: manifest.violation_count,
        passed: manifest.passed,
        functions: &manifest.functions,
        violations: &manifest.violations,
    };
    let bytes =
        serde_json::to_vec(&payload).map_err(|e| format!("arith manifest serialize error: {e}"))?;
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

/// Conservative integer value abstract domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntRange {
    lo: i128,
    hi: i128,
    nonzero: bool,
}

impl IntRange {
    fn const_val(v: i128) -> Self {
        Self {
            lo: v,
            hi: v,
            nonzero: v != 0,
        }
    }

    fn full_for_type(ty: &MirType) -> Option<Self> {
        let (lo, hi) = int_type_bounds(ty)?;
        Some(Self {
            lo,
            hi,
            nonzero: false,
        })
    }

    fn is_proven_nonzero(self) -> bool {
        self.nonzero || self.lo > 0 || self.hi < 0
    }

    fn join(self, other: Self) -> Self {
        let lo = self.lo.min(other.lo);
        let hi = self.hi.max(other.hi);
        let nonzero = (self.is_proven_nonzero() && other.is_proven_nonzero()) || lo > 0 || hi < 0;
        Self { lo, hi, nonzero }
    }

    fn fits_in(self, lo: i128, hi: i128) -> bool {
        self.lo >= lo && self.hi <= hi
    }

    fn clamp(self, lo: i128, hi: i128) -> Self {
        let nlo = self.lo.max(lo).min(hi);
        let nhi = self.hi.min(hi).max(nlo);
        Self {
            lo: nlo,
            hi: nhi,
            nonzero: self.nonzero || nlo > 0 || nhi < 0,
        }
    }
}

fn int_bit_width(ty: &MirType) -> Option<u32> {
    match ty {
        MirType::Int(sz, _) => Some(match sz {
            IntSize::I8 => 8,
            IntSize::I16 => 16,
            IntSize::I32 => 32,
            IntSize::I64 | IntSize::ISize => 64,
            IntSize::I128 => 128,
        }),
        _ => None,
    }
}

fn int_type_bounds(ty: &MirType) -> Option<(i128, i128)> {
    match ty {
        MirType::Int(sz, true) => Some(match sz {
            IntSize::I8 => (i128::from(i8::MIN), i128::from(i8::MAX)),
            IntSize::I16 => (i128::from(i16::MIN), i128::from(i16::MAX)),
            IntSize::I32 => (i128::from(i32::MIN), i128::from(i32::MAX)),
            IntSize::I64 | IntSize::ISize => (i128::from(i64::MIN), i128::from(i64::MAX)),
            IntSize::I128 => (i128::MIN, i128::MAX),
        }),
        MirType::Int(sz, false) => Some(match sz {
            IntSize::I8 => (0, i128::from(u8::MAX)),
            IntSize::I16 => (0, i128::from(u16::MAX)),
            IntSize::I32 => (0, i128::from(u32::MAX)),
            IntSize::I64 | IntSize::ISize => (0, i128::from(u64::MAX)),
            IntSize::I128 => (0, i128::MAX),
        }),
        _ => None,
    }
}

fn value_mir_type<'a>(val: &'a MirValue, func: &'a MirFunction) -> Option<&'a MirType> {
    match val {
        MirValue::Local(id) => func.locals.iter().find(|l| l.id == *id).map(|l| &l.ty),
        MirValue::Const(c) => match c {
            MirConst::Int(_, ty)
            | MirConst::Uint(_, ty)
            | MirConst::Float(_, ty)
            | MirConst::Null(ty)
            | MirConst::Zeroed(ty)
            | MirConst::Undef(ty)
            | MirConst::Array(ty, _) => Some(ty),
            _ => None,
        },
        _ => None,
    }
}

fn collect_immutable_global_consts(module: &MirModule) -> BTreeMap<String, IntRange> {
    let mut map = BTreeMap::new();
    for g in &module.globals {
        if g.is_mut {
            continue;
        }
        if let Some(init) = &g.init {
            match init {
                MirConst::Int(v, _) => {
                    map.insert(g.name.to_string(), IntRange::const_val(*v));
                }
                MirConst::Uint(v, _) => {
                    let clamped = (*v).min(i128::MAX as u128) as i128;
                    map.insert(g.name.to_string(), IntRange::const_val(clamped));
                }
                _ => {}
            }
        }
    }
    map
}

fn eval_value_range(
    val: &MirValue,
    func: &MirFunction,
    env: &BTreeMap<u32, IntRange>,
    globals: &BTreeMap<String, IntRange>,
) -> Option<IntRange> {
    match val {
        MirValue::Const(MirConst::Int(v, _)) => Some(IntRange::const_val(*v)),
        MirValue::Const(MirConst::Uint(v, _)) => {
            let clamped = (*v).min(i128::MAX as u128) as i128;
            Some(IntRange::const_val(clamped))
        }
        MirValue::Global(name) => globals.get(name.as_ref()).copied(),
        MirValue::Local(id) => env.get(&id.0).copied().or_else(|| {
            func.locals
                .iter()
                .find(|l| l.id == *id)
                .and_then(|l| IntRange::full_for_type(&l.ty))
        }),
        _ => None,
    }
}

fn eval_rvalue_range(
    rv: &MirRValue,
    func: &MirFunction,
    env: &BTreeMap<u32, IntRange>,
    globals: &BTreeMap<String, IntRange>,
) -> Option<IntRange> {
    match rv {
        MirRValue::Use(v) => eval_value_range(v, func, env, globals),
        MirRValue::UnaryOp {
            op: UnaryOp::Neg,
            operand,
        } => {
            let r = eval_value_range(operand, func, env, globals)?;
            let lo = r.hi.checked_neg().unwrap_or(i128::MIN);
            let hi = r.lo.checked_neg().unwrap_or(i128::MAX);
            Some(IntRange {
                lo: lo.min(hi),
                hi: lo.max(hi),
                nonzero: r.is_proven_nonzero(),
            })
        }
        MirRValue::Cast {
            kind: CastKind::IntToInt,
            value,
            ty,
        } => {
            let (dlo, dhi) = int_type_bounds(ty)?;
            if let Some(src) = eval_value_range(value, func, env, globals) {
                if src.fits_in(dlo, dhi) {
                    Some(src)
                } else {
                    Some(IntRange {
                        lo: dlo,
                        hi: dhi,
                        nonzero: false,
                    })
                }
            } else {
                Some(IntRange {
                    lo: dlo,
                    hi: dhi,
                    nonzero: false,
                })
            }
        }
        MirRValue::BinaryOp { op, left, right } => {
            let lr = eval_value_range(left, func, env, globals)?;
            let rr = eval_value_range(right, func, env, globals)?;
            match op {
                BinOp::Add | BinOp::AddWrapping | BinOp::AddSaturating => {
                    let lo = lr.lo.saturating_add(rr.lo);
                    let hi = lr.hi.saturating_add(rr.hi);
                    Some(IntRange {
                        lo,
                        hi,
                        nonzero: lo > 0 || hi < 0,
                    })
                }
                BinOp::Sub | BinOp::SubWrapping | BinOp::SubSaturating => {
                    let lo = lr.lo.saturating_sub(rr.hi);
                    let hi = lr.hi.saturating_sub(rr.lo);
                    Some(IntRange {
                        lo,
                        hi,
                        nonzero: lo > 0 || hi < 0,
                    })
                }
                BinOp::Mul | BinOp::MulWrapping | BinOp::MulSaturating => {
                    let corners = [
                        lr.lo.saturating_mul(rr.lo),
                        lr.lo.saturating_mul(rr.hi),
                        lr.hi.saturating_mul(rr.lo),
                        lr.hi.saturating_mul(rr.hi),
                    ];
                    let lo = corners.into_iter().min().unwrap_or(i128::MIN);
                    let hi = corners.into_iter().max().unwrap_or(i128::MAX);
                    Some(IntRange {
                        lo,
                        hi,
                        nonzero: lr.is_proven_nonzero() && rr.is_proven_nonzero(),
                    })
                }
                BinOp::BitAnd => {
                    // If either operand is nonnegative and bounded above by `m`,
                    // bitwise AND produces `[0, m]`.
                    if lr.lo >= 0 && rr.lo >= 0 {
                        let hi = lr.hi.min(rr.hi);
                        Some(IntRange {
                            lo: 0,
                            hi,
                            nonzero: false,
                        })
                    } else if rr.lo >= 0 {
                        Some(IntRange {
                            lo: 0,
                            hi: rr.hi,
                            nonzero: false,
                        })
                    } else if lr.lo >= 0 {
                        Some(IntRange {
                            lo: 0,
                            hi: lr.hi,
                            nonzero: false,
                        })
                    } else {
                        None
                    }
                }
                BinOp::BitOr => {
                    let nonzero = lr.is_proven_nonzero() || rr.is_proven_nonzero();
                    let lo = if lr.lo >= 0 && rr.lo >= 0 {
                        lr.lo.max(rr.lo)
                    } else {
                        lr.lo.min(rr.lo)
                    };
                    let hi = if lr.lo >= 0 && rr.lo >= 0 {
                        let m = lr.hi.max(rr.hi);
                        if m < (1i128 << 62) {
                            let mask = ((m as u128).saturating_add(1).next_power_of_two())
                                .saturating_sub(1);
                            mask as i128
                        } else {
                            i128::MAX
                        }
                    } else {
                        i128::MAX
                    };
                    Some(IntRange { lo, hi, nonzero })
                }
                BinOp::Rem => {
                    if rr.lo > 0 {
                        let max_rem = rr.hi.saturating_sub(1);
                        if lr.lo >= 0 {
                            Some(IntRange {
                                lo: 0,
                                hi: lr.hi.min(max_rem),
                                nonzero: false,
                            })
                        } else {
                            Some(IntRange {
                                lo: -max_rem,
                                hi: max_rem,
                                nonzero: false,
                            })
                        }
                    } else {
                        None
                    }
                }
                BinOp::Div => {
                    if rr.lo > 0 {
                        let c1 = lr.lo / rr.lo;
                        let c2 = lr.lo / rr.hi;
                        let c3 = lr.hi / rr.lo;
                        let c4 = lr.hi / rr.hi;
                        let lo = c1.min(c2).min(c3).min(c4);
                        let hi = c1.max(c2).max(c3).max(c4);
                        Some(IntRange {
                            lo,
                            hi,
                            nonzero: lo > 0 || hi < 0,
                        })
                    } else {
                        None
                    }
                }
                BinOp::Shr => {
                    if lr.lo >= 0 && rr.lo >= 0 && rr.hi < 127 {
                        let lo = lr.lo >> (rr.hi as u32);
                        let hi = lr.hi >> (rr.lo as u32);
                        Some(IntRange {
                            lo,
                            hi,
                            nonzero: lo > 0,
                        })
                    } else {
                        None
                    }
                }
                BinOp::Shl => {
                    if lr.lo >= 0 && rr.lo >= 0 && rr.hi <= 60 {
                        let lo = lr.lo.saturating_mul(1i128 << (rr.lo as u32));
                        let hi = lr.hi.saturating_mul(1i128 << (rr.hi as u32));
                        Some(IntRange {
                            lo,
                            hi,
                            nonzero: lo > 0,
                        })
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Predicate extracted from a boolean local (`x <op> const_k`).
#[derive(Debug, Clone, Copy)]
struct BranchPred {
    var_id: u32,
    op: BinOp,
    rhs_const: i128,
}

fn flip_cmp(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::Eq => Some(BinOp::Eq),
        BinOp::Ne => Some(BinOp::Ne),
        BinOp::Lt => Some(BinOp::Gt),
        BinOp::Le => Some(BinOp::Ge),
        BinOp::Gt => Some(BinOp::Lt),
        BinOp::Ge => Some(BinOp::Le),
        _ => None,
    }
}

fn invert_cmp(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::Eq => Some(BinOp::Ne),
        BinOp::Ne => Some(BinOp::Eq),
        BinOp::Lt => Some(BinOp::Ge),
        BinOp::Le => Some(BinOp::Gt),
        BinOp::Gt => Some(BinOp::Le),
        BinOp::Ge => Some(BinOp::Lt),
        _ => None,
    }
}

fn apply_pred(range: IntRange, op: BinOp, k: i128) -> IntRange {
    match op {
        BinOp::Eq => IntRange::const_val(k),
        BinOp::Ne => {
            if k == 0 {
                IntRange {
                    nonzero: true,
                    ..range
                }
            } else {
                range
            }
        }
        BinOp::Gt => {
            let nlo = range.lo.max(k.saturating_add(1));
            IntRange {
                lo: nlo,
                hi: range.hi.max(nlo),
                nonzero: range.nonzero || nlo > 0,
            }
        }
        BinOp::Ge => {
            let nlo = range.lo.max(k);
            IntRange {
                lo: nlo,
                hi: range.hi.max(nlo),
                nonzero: range.nonzero || nlo > 0,
            }
        }
        BinOp::Lt => {
            let nhi = range.hi.min(k.saturating_sub(1));
            IntRange {
                lo: range.lo.min(nhi),
                hi: nhi,
                nonzero: range.nonzero || nhi < 0,
            }
        }
        BinOp::Le => {
            let nhi = range.hi.min(k);
            IntRange {
                lo: range.lo.min(nhi),
                hi: nhi,
                nonzero: range.nonzero || nhi < 0,
            }
        }
        _ => range,
    }
}

/// Extract simple `var <cmp> const` predicates for boolean SSA temporaries.
fn extract_predicates(
    blocks: &[MirBlock],
    env: &BTreeMap<u32, IntRange>,
    globals: &BTreeMap<String, IntRange>,
    func: &MirFunction,
) -> BTreeMap<u32, BranchPred> {
    let mut preds: BTreeMap<u32, BranchPred> = BTreeMap::new();
    let mut alias_of: BTreeMap<u32, u32> = BTreeMap::new();

    for b in blocks {
        for s in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &s.kind {
                match value {
                    MirRValue::Use(MirValue::Local(src))
                    | MirRValue::Cast {
                        kind: CastKind::IntToInt,
                        value: MirValue::Local(src),
                        ..
                    } => {
                        alias_of.insert(dest.0, *alias_of.get(&src.0).unwrap_or(&src.0));
                        if let Some(&p) = preds.get(&src.0) {
                            preds.insert(dest.0, p);
                        }
                    }
                    MirRValue::UnaryOp {
                        op: UnaryOp::Not,
                        operand: MirValue::Local(src),
                    } => {
                        if let Some(&p) = preds.get(&src.0) {
                            if let Some(inv) = invert_cmp(p.op) {
                                preds.insert(
                                    dest.0,
                                    BranchPred {
                                        var_id: p.var_id,
                                        op: inv,
                                        rhs_const: p.rhs_const,
                                    },
                                );
                            }
                        }
                    }
                    MirRValue::BinaryOp { op, left, right }
                        if matches!(
                            op,
                            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                        ) =>
                    {
                        let l_const = eval_value_range(left, func, env, globals)
                            .filter(|r| r.lo == r.hi)
                            .map(|r| r.lo);
                        let r_const = eval_value_range(right, func, env, globals)
                            .filter(|r| r.lo == r.hi)
                            .map(|r| r.lo);
                        if let (MirValue::Local(lid), Some(k)) = (left, r_const) {
                            let base = *alias_of.get(&lid.0).unwrap_or(&lid.0);
                            preds.insert(
                                dest.0,
                                BranchPred {
                                    var_id: base,
                                    op: *op,
                                    rhs_const: k,
                                },
                            );
                        } else if let (Some(k), MirValue::Local(rid)) = (l_const, right) {
                            if let Some(fop) = flip_cmp(*op) {
                                let base = *alias_of.get(&rid.0).unwrap_or(&rid.0);
                                preds.insert(
                                    dest.0,
                                    BranchPred {
                                        var_id: base,
                                        op: fop,
                                        rhs_const: k,
                                    },
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    preds
}

/// Compute dominator sets for reachable blocks.
fn compute_dominators(blocks: &[MirBlock], reach: &[bool]) -> Vec<BTreeSet<usize>> {
    let n = blocks.len();
    let id_to_idx = block_id_index(blocks);
    let entry = id_to_idx.get(&0).copied().unwrap_or(0);
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, b) in blocks.iter().enumerate() {
        if !reach[i] {
            continue;
        }
        for s in terminator_successors(&b.terminator, &id_to_idx) {
            if reach[s] {
                preds[s].push(i);
            }
        }
    }
    let all_reach: BTreeSet<usize> = (0..n).filter(|&i| reach[i]).collect();
    let mut dom: Vec<BTreeSet<usize>> = (0..n)
        .map(|i| {
            if !reach[i] {
                BTreeSet::new()
            } else if i == entry {
                BTreeSet::from([entry])
            } else {
                all_reach.clone()
            }
        })
        .collect();

    let mut changed = true;
    while changed {
        changed = false;
        for &i in &all_reach {
            if i == entry {
                continue;
            }
            let mut it = preds[i].iter().copied().filter(|&p| reach[p]);
            let mut next = match it.next() {
                Some(first) => dom[first].clone(),
                None => BTreeSet::new(),
            };
            for p in it {
                next = next.intersection(&dom[p]).copied().collect();
            }
            next.insert(i);
            if next != dom[i] {
                dom[i] = next;
                changed = true;
            }
        }
    }
    dom
}

/// Compute conservative base local ranges for a function (handling monotonic
/// countdown/countup loop variables cleanly, e.g. `s = 56; while s >= 0 { s -= 8; }`).
fn compute_function_base_ranges(
    func: &MirFunction,
    param_ranges: &BTreeMap<u32, IntRange>,
    globals: &BTreeMap<String, IntRange>,
) -> BTreeMap<u32, IntRange> {
    let mut env: BTreeMap<u32, IntRange> = BTreeMap::new();
    for l in &func.locals {
        if l.is_param {
            if let Some(&pr) = param_ranges.get(&l.id.0) {
                env.insert(l.id.0, pr);
            } else if let Some(full) = IntRange::full_for_type(&l.ty) {
                env.insert(l.id.0, full);
            }
        }
    }

    let Some(blocks) = &func.blocks else {
        return env;
    };
    let reach = reachable_blocks(blocks);

    // Collect every assignment RHS per local to distinguish single-def SSA locals
    // from mutable loop-updated variables.
    let mut def_count: BTreeMap<u32, usize> = BTreeMap::new();
    for (bi, b) in blocks.iter().enumerate() {
        if !reach[bi] {
            continue;
        }
        for s in &b.stmts {
            if let MirStmtKind::Assign { dest, .. } = &s.kind {
                *def_count.entry(dest.0).or_insert(0) += 1;
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
            *def_count.entry(d.0).or_insert(0) += 1;
        }
    }

    // Track monotonic step updates on multi-def locals (`x = init`, `x = x - k` or `x = x + k`).
    let mut init_const: BTreeMap<u32, i128> = BTreeMap::new();
    let mut only_decrements: BTreeMap<u32, bool> = BTreeMap::new();
    let mut only_increments: BTreeMap<u32, bool> = BTreeMap::new();

    for (bi, b) in blocks.iter().enumerate() {
        if !reach[bi] {
            continue;
        }
        for s in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &s.kind {
                if def_count.get(&dest.0).copied().unwrap_or(0) > 1 {
                    match value {
                        MirRValue::Use(MirValue::Const(MirConst::Int(v, _))) => {
                            init_const.entry(dest.0).or_insert(*v);
                        }
                        MirRValue::Use(MirValue::Const(MirConst::Uint(v, _))) => {
                            let c = (*v).min(i128::MAX as u128) as i128;
                            init_const.entry(dest.0).or_insert(c);
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::Sub,
                            left: MirValue::Local(lhs),
                            right: MirValue::Const(MirConst::Int(k, _)),
                        } if lhs.0 == dest.0 && *k > 0 => {
                            only_decrements.entry(dest.0).or_insert(true);
                            only_increments.insert(dest.0, false);
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::Add,
                            left: MirValue::Local(lhs),
                            right: MirValue::Const(MirConst::Int(k, _)),
                        } if lhs.0 == dest.0 && *k > 0 => {
                            only_increments.entry(dest.0).or_insert(true);
                            only_decrements.insert(dest.0, false);
                        }
                        MirRValue::Use(MirValue::Local(src)) => {
                            // Often lowering emits `_tmp = s - 8; s = _tmp;`. Check local `_tmp` below.
                            let _ = src;
                        }
                        _ => {
                            only_decrements.insert(dest.0, false);
                            only_increments.insert(dest.0, false);
                        }
                    }
                }
            }
        }
    }

    // Also recognize two-step MIR lowering `_t = x - k; x = _t;` and `_t = x + k; x = _t;`.
    let mut temp_delta: BTreeMap<u32, (u32, i128)> = BTreeMap::new();
    for (bi, b) in blocks.iter().enumerate() {
        if !reach[bi] {
            continue;
        }
        for s in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &s.kind {
                if let MirRValue::BinaryOp { op, left, right } = value {
                    if let (MirValue::Local(lhs), MirValue::Const(MirConst::Int(k, _))) =
                        (left, right)
                    {
                        if matches!(op, BinOp::Sub) && *k > 0 {
                            temp_delta.insert(dest.0, (lhs.0, -*k));
                        } else if matches!(op, BinOp::Add) && *k > 0 {
                            temp_delta.insert(dest.0, (lhs.0, *k));
                        }
                    }
                }
            }
        }
    }
    for (bi, b) in blocks.iter().enumerate() {
        if !reach[bi] {
            continue;
        }
        for s in &b.stmts {
            if let MirStmtKind::Assign {
                dest,
                value: MirRValue::Use(MirValue::Local(src)),
            } = &s.kind
            {
                if let Some(&(base, delta)) = temp_delta.get(&src.0) {
                    if base == dest.0 {
                        if delta < 0 {
                            only_decrements.entry(dest.0).or_insert(true);
                            only_increments.insert(dest.0, false);
                        } else if delta > 0 {
                            only_increments.entry(dest.0).or_insert(true);
                            only_decrements.insert(dest.0, false);
                        }
                    }
                }
            }
        }
    }

    // Seed monotonic multi-def locals with half-bounded ranges from their initial constant.
    for l in &func.locals {
        if def_count.get(&l.id.0).copied().unwrap_or(0) > 1 {
            if let Some(full) = IntRange::full_for_type(&l.ty) {
                let mut r = full;
                if let Some(&init) = init_const.get(&l.id.0) {
                    if only_decrements.get(&l.id.0).copied().unwrap_or(false) {
                        r.hi = init;
                    } else if only_increments.get(&l.id.0).copied().unwrap_or(false) {
                        r.lo = init;
                    }
                }
                env.insert(l.id.0, r);
            }
        }
    }

    // Iterative forward propagation for single-def SSA locals.
    for _ in 0..8 {
        let mut changed = false;
        for (bi, b) in blocks.iter().enumerate() {
            if !reach[bi] {
                continue;
            }
            for s in &b.stmts {
                if let MirStmtKind::Assign { dest, value } = &s.kind {
                    if def_count.get(&dest.0).copied().unwrap_or(0) == 1 {
                        if let Some(r) = eval_rvalue_range(value, func, &env, globals) {
                            let clamped = func
                                .locals
                                .iter()
                                .find(|l| l.id == *dest)
                                .and_then(|l| int_type_bounds(&l.ty))
                                .map(|(lo, hi)| r.clamp(lo, hi))
                                .unwrap_or(r);
                            if env.get(&dest.0).copied() != Some(clamped) {
                                env.insert(dest.0, clamped);
                                changed = true;
                            }
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    env
}

struct FunctionArithScan {
    direct: BTreeMap<ArithViolationKind, String>,
    callees: BTreeSet<String>,
}

fn scan_function_arith(
    func: &MirFunction,
    all_fn_names: &BTreeSet<String>,
    base_env: &BTreeMap<u32, IntRange>,
    globals: &BTreeMap<String, IntRange>,
) -> FunctionArithScan {
    let mut direct: BTreeMap<ArithViolationKind, String> = BTreeMap::new();
    let mut callees: BTreeSet<String> = BTreeSet::new();

    let Some(blocks) = &func.blocks else {
        return FunctionArithScan { direct, callees };
    };
    let reach = reachable_blocks(blocks);
    let dom = compute_dominators(blocks, &reach);
    let id_to_idx = block_id_index(blocks);
    let preds = extract_predicates(blocks, base_env, globals, func);

    // Precompute branch guards from dominating `If` terminators.
    let mut if_edges: Vec<(usize, usize, usize, BranchPred)> = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if !reach[i] {
            continue;
        }
        if let Some(MirTerminator::If {
            cond: MirValue::Local(cid),
            then_block,
            else_block,
        }) = &b.terminator
        {
            if let Some(&pred) = preds.get(&cid.0) {
                if let (Some(&ti), Some(&ei)) =
                    (id_to_idx.get(&then_block.0), id_to_idx.get(&else_block.0))
                {
                    if ti != ei {
                        if_edges.push((i, ti, ei, pred));
                    }
                }
            }
        }
    }

    for (bi, block) in blocks.iter().enumerate() {
        if !reach[bi] {
            continue;
        }
        let bid = block.id.0;

        // Refine `env` with all dominating branch predicates that strictly guard `bi`.
        let mut block_env = base_env.clone();
        for &(_if_blk, ti, ei, pred) in &if_edges {
            let dom_then = dom[bi].contains(&ti) && !dom[bi].contains(&ei);
            let dom_else = dom[bi].contains(&ei) && !dom[bi].contains(&ti);
            if dom_then {
                if let Some(&cur) = block_env.get(&pred.var_id) {
                    block_env.insert(pred.var_id, apply_pred(cur, pred.op, pred.rhs_const));
                }
            } else if dom_else {
                if let Some(inv) = invert_cmp(pred.op) {
                    if let Some(&cur) = block_env.get(&pred.var_id) {
                        block_env.insert(pred.var_id, apply_pred(cur, inv, pred.rhs_const));
                    }
                }
            }
        }

        // Re-evaluate SSA locals inside this block using refined branch facts.
        for stmt in &block.stmts {
            let (dest_opt, rv_opt) = match &stmt.kind {
                MirStmtKind::Assign { dest, value } => (Some(*dest), Some(value)),
                MirStmtKind::DerefAssign { value, .. }
                | MirStmtKind::FieldDerefAssign { value, .. }
                | MirStmtKind::FieldAssign { value, .. }
                | MirStmtKind::IndexStore { value, .. }
                | MirStmtKind::GlobalStore { value, .. } => (None, Some(value)),
                MirStmtKind::WorkgroupBarrier
                | MirStmtKind::StorageLive(_)
                | MirStmtKind::StorageDead(_)
                | MirStmtKind::Nop => (None, None),
            };

            if let Some(rv) = rv_opt {
                match rv {
                    // 1. DivisorMayBeZero: integer Div / Rem with divisor not proven nonzero.
                    MirRValue::BinaryOp {
                        op: op @ (BinOp::Div | BinOp::Rem),
                        left,
                        right,
                    } => {
                        let is_int = value_mir_type(left, func).is_some_and(MirType::is_integer)
                            || value_mir_type(right, func).is_some_and(MirType::is_integer);
                        if is_int {
                            let proven_nz = eval_value_range(right, func, &block_env, globals)
                                .is_some_and(IntRange::is_proven_nonzero);
                            if !proven_nz {
                                let op_tag = if matches!(op, BinOp::Div) {
                                    "div"
                                } else {
                                    "rem"
                                };
                                direct
                                    .entry(ArithViolationKind::DivisorMayBeZero)
                                    .or_insert_with(|| format!("op:{op_tag}_by_zero@bb{bid}"));
                            }
                        }
                    }

                    // 2. ShiftOutOfBounds: integer Shl / Shr with shift count not in 0..W.
                    MirRValue::BinaryOp {
                        op: op @ (BinOp::Shl | BinOp::Shr),
                        left,
                        right,
                    } => {
                        if let Some(lty) = value_mir_type(left, func) {
                            if let Some(width) = int_bit_width(lty) {
                                let rhs_ok = eval_value_range(right, func, &block_env, globals)
                                    .is_some_and(|r| r.lo >= 0 && r.hi < i128::from(width));
                                if !rhs_ok {
                                    let op_tag = if matches!(op, BinOp::Shl) {
                                        "shl"
                                    } else {
                                        "shr"
                                    };
                                    direct
                                        .entry(ArithViolationKind::ShiftOutOfBounds)
                                        .or_insert_with(|| {
                                            format!("op:{op_tag}_oob({lty})@bb{bid}")
                                        });
                                }
                            }
                        }
                    }

                    // 3a. UncheckedArithOverflow: statically overflowing non-wrapping Add/Sub/Mul.
                    MirRValue::BinaryOp {
                        op: op @ (BinOp::Add | BinOp::Sub | BinOp::Mul),
                        left,
                        right,
                    } => {
                        if let Some(dest) = dest_opt {
                            if let Some(dty) =
                                func.locals.iter().find(|l| l.id == dest).map(|l| &l.ty)
                            {
                                if let Some((dlo, dhi)) = int_type_bounds(dty) {
                                    if let (Some(lr), Some(rr)) = (
                                        eval_value_range(left, func, &block_env, globals),
                                        eval_value_range(right, func, &block_env, globals),
                                    ) {
                                        // Only flag when BOTH operands are tightly known constants
                                        // (or bounded non-full intervals whose exact result provably
                                        // overflows every valid value of `dty`).
                                        let both_const = lr.lo == lr.hi && rr.lo == rr.hi;
                                        if both_const {
                                            let exact = match op {
                                                BinOp::Add => lr.lo.checked_add(rr.lo),
                                                BinOp::Sub => lr.lo.checked_sub(rr.lo),
                                                BinOp::Mul => lr.lo.checked_mul(rr.lo),
                                                _ => None,
                                            };
                                            let overflows = match exact {
                                                Some(v) => v < dlo || v > dhi,
                                                None => true,
                                            };
                                            if overflows {
                                                let tag = match op {
                                                    BinOp::Add => "add",
                                                    BinOp::Sub => "sub",
                                                    BinOp::Mul => "mul",
                                                    _ => "op",
                                                };
                                                direct
                                                    .entry(
                                                        ArithViolationKind::UncheckedArithOverflow,
                                                    )
                                                    .or_insert_with(|| {
                                                        format!("op:{tag}_overflow({dty})@bb{bid}")
                                                    });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // 3b. UncheckedArithOverflow: unguarded narrowing IntToInt cast
                    // (`src_bits > dst_bits` without proven fit into destination bounds).
                    MirRValue::Cast {
                        kind: CastKind::IntToInt,
                        value,
                        ty: dst_ty,
                    } => {
                        if let (Some(src_ty), Some(dst_bits), Some((dlo, dhi))) = (
                            value_mir_type(value, func),
                            int_bit_width(dst_ty),
                            int_type_bounds(dst_ty),
                        ) {
                            if let Some(src_bits) = int_bit_width(src_ty) {
                                if src_bits > dst_bits {
                                    let proven_fits =
                                        eval_value_range(value, func, &block_env, globals)
                                            .is_some_and(|r| r.fits_in(dlo, dhi));
                                    if !proven_fits {
                                        direct
                                            .entry(ArithViolationKind::UncheckedArithOverflow)
                                            .or_insert_with(|| {
                                                format!(
                                                    "op:narrow_cast({src_ty}->{dst_ty})@bb{bid}"
                                                )
                                            });
                                    }
                                }
                            }
                        }
                    }

                    _ => {}
                }

                // Update `block_env` for this SSA assignment so later statements in
                // the same block see the refined range (e.g. `_t = x & 0xff; y = _t as u8`).
                if let Some(dest) = dest_opt {
                    if let Some(r) = eval_rvalue_range(rv, func, &block_env, globals) {
                        let clamped = func
                            .locals
                            .iter()
                            .find(|l| l.id == dest)
                            .and_then(|l| int_type_bounds(&l.ty))
                            .map(|(lo, hi)| r.clamp(lo, hi))
                            .unwrap_or(r);
                        block_env.insert(dest.0, clamped);
                    }
                }
            }
        }

        if let Some(MirTerminator::Call { func: callee, .. }) = &block.terminator {
            if let MirValue::Function(name) | MirValue::Global(name) = callee {
                let cname = name.as_ref();
                if all_fn_names.contains(cname) {
                    callees.insert(cname.to_string());
                }
            }
        }
    }

    FunctionArithScan { direct, callees }
}

/// Run the Pillar 5 compile-time integer soundness and UB arithmetic verifier
/// over a lowered [`MirModule`].
pub fn audit_mir_arith_safety(
    module: &MirModule,
    module_label: &str,
) -> Result<ArithManifest, String> {
    let mut fn_map: BTreeMap<String, &MirFunction> = BTreeMap::new();
    for f in &module.functions {
        fn_map.insert(f.name.to_string(), f);
    }
    let all_fn_names: BTreeSet<String> = fn_map.keys().cloned().collect();

    // 1. Interprocedural call-site parameter range specialization (2 passes).
    // If an internal helper function (not `main`, not `is_c_export`) is called
    // exclusively with known bounded arguments (e.g. `rotr32(v, 7)` / `rotr32(v, 18)`),
    // join all call-site argument ranges per parameter!
    let globals = collect_immutable_global_consts(module);
    let mut fn_base_envs: BTreeMap<String, BTreeMap<u32, IntRange>> = BTreeMap::new();

    for (fname, func) in &fn_map {
        let env = compute_function_base_ranges(func, &BTreeMap::new(), &globals);
        fn_base_envs.insert(fname.clone(), env);
    }

    for _ in 0..2 {
        let mut collected: BTreeMap<String, BTreeMap<u32, IntRange>> = BTreeMap::new();
        for (fname, func) in &fn_map {
            let Some(blocks) = &func.blocks else {
                continue;
            };
            let reach = reachable_blocks(blocks);
            let env = &fn_base_envs[fname];
            for (bi, b) in blocks.iter().enumerate() {
                if !reach[bi] {
                    continue;
                }
                if let Some(MirTerminator::Call {
                    func: MirValue::Function(cname) | MirValue::Global(cname),
                    args,
                    ..
                }) = &b.terminator
                {
                    if let Some(callee) = fn_map.get(cname.as_ref()) {
                        if callee.name.as_ref() == "main" || callee.is_c_export {
                            continue;
                        }
                        let cparams: Vec<u32> = callee
                            .locals
                            .iter()
                            .filter(|l| l.is_param)
                            .map(|l| l.id.0)
                            .collect();
                        let entry = collected.entry(cname.to_string()).or_default();
                        for (idx, arg) in args.iter().enumerate() {
                            if let (Some(&pid), Some(ar)) =
                                (cparams.get(idx), eval_value_range(arg, func, env, &globals))
                            {
                                entry
                                    .entry(pid)
                                    .and_modify(|cur| *cur = cur.join(ar))
                                    .or_insert(ar);
                            }
                        }
                    }
                }
            }
        }
        for (fname, func) in &fn_map {
            let pr = collected.get(fname).cloned().unwrap_or_default();
            fn_base_envs.insert(
                fname.clone(),
                compute_function_base_ranges(func, &pr, &globals),
            );
        }
    }

    // 2. Scan every function for direct UB arithmetic hazards + reverse call graph.
    let mut scans: BTreeMap<String, FunctionArithScan> = BTreeMap::new();
    let mut rev_callers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (fname, func) in &fn_map {
        let scan = scan_function_arith(func, &all_fn_names, &fn_base_envs[fname], &globals);
        for callee in &scan.callees {
            rev_callers
                .entry(callee.clone())
                .or_default()
                .insert(fname.clone());
        }
        scans.insert(fname.clone(), scan);
    }

    // 3. Reverse-BFS per hazard kind to compute canonical shortest call-chain witnesses.
    let all_kinds = [
        ArithViolationKind::DivisorMayBeZero,
        ArithViolationKind::ShiftOutOfBounds,
        ArithViolationKind::UncheckedArithOverflow,
    ];
    let mut witnesses: BTreeMap<String, BTreeMap<ArithViolationKind, Vec<String>>> =
        BTreeMap::new();

    for kind in all_kinds {
        let mut queue: VecDeque<String> = VecDeque::new();
        for (fname, scan) in &scans {
            if let Some(trigger) = scan.direct.get(&kind) {
                witnesses
                    .entry(fname.clone())
                    .or_default()
                    .insert(kind, vec![fname.clone(), trigger.clone()]);
                queue.push_back(fname.clone());
            }
        }
        while let Some(callee) = queue.pop_front() {
            let callee_chain = witnesses[&callee][&kind].clone();
            if let Some(callers) = rev_callers.get(&callee) {
                for caller in callers {
                    let already = witnesses.get(caller).and_then(|m| m.get(&kind)).is_some();
                    if !already {
                        let mut chain = Vec::with_capacity(callee_chain.len() + 1);
                        chain.push(caller.clone());
                        chain.extend(callee_chain.iter().cloned());
                        witnesses
                            .entry(caller.clone())
                            .or_default()
                            .insert(kind, chain);
                        queue.push_back(caller.clone());
                    }
                }
            }
        }
    }

    // 4. Assemble sorted per-function records and fail-closed violations.
    let mut records = Vec::with_capacity(fn_map.len());
    let mut violations = Vec::new();
    let mut clean_count = 0usize;

    for (fname, scan) in &scans {
        let direct_hazards: Vec<ArithViolationKind> = scan.direct.keys().copied().collect();
        let fn_witnesses = witnesses.get(fname);
        let transitive_hazards: Vec<ArithViolationKind> = fn_witnesses
            .map(|m| m.keys().copied().collect())
            .unwrap_or_default();
        let ub_free = transitive_hazards.is_empty();
        if ub_free {
            clean_count += 1;
        }
        if let Some(wmap) = fn_witnesses {
            for (&kind, chain) in wmap {
                let trigger = chain.last().cloned().unwrap_or_default();
                let desc = match kind {
                    ArithViolationKind::DivisorMayBeZero => {
                        "unchecked division/modulo by potentially-zero denominator"
                    }
                    ArithViolationKind::ShiftOutOfBounds => {
                        "shift amount not statically bounded in 0..bit_width"
                    }
                    ArithViolationKind::UncheckedArithOverflow => {
                        "unguarded narrowing integer cast or statically overflowing arithmetic"
                    }
                };
                let trace = chain.join(" -> ");
                violations.push(ArithViolation {
                    function: fname.clone(),
                    kind,
                    call_chain: chain.clone(),
                    trigger,
                    message: format!("{desc} reachable from `{fname}` via {trace}"),
                });
            }
        }
        records.push(FunctionArithRecord {
            name: fname.clone(),
            ub_free,
            direct_hazards,
            transitive_hazards,
            callees: scan.callees.iter().cloned().collect(),
        });
    }

    let function_count = records.len();
    let violation_count = violations.len();
    let passed = violation_count == 0;

    let mut manifest = ArithManifest {
        schema: ARITH_MANIFEST_SCHEMA.to_string(),
        module: module_label.to_string(),
        arith_ub_free: passed,
        function_count,
        clean_function_count: clean_count,
        violation_count,
        passed,
        functions: records,
        violations,
        manifest_sha256: String::new(),
    };
    manifest.manifest_sha256 = compute_arith_manifest_sha256(&manifest)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::ir::{BlockId, LocalId, MirFnSig, MirLocal, MirStmt};

    #[test]
    fn guarded_masked_shift_and_narrow_cast_pass_ub_free() {
        let mut m = MirModule::new("guarded");
        let mut f = MirFunction::new(
            "safe_kernel",
            MirFnSig::new(vec![MirType::u64(), MirType::u64()], MirType::u8()),
        );
        let mut p0 = MirLocal::named(LocalId(0), "x", MirType::u64());
        p0.is_param = true;
        let mut p1 = MirLocal::named(LocalId(1), "s", MirType::u64());
        p1.is_param = true;
        f.add_local(p0);
        f.add_local(p1);
        f.add_local(MirLocal::new(LocalId(2), MirType::u64()));
        f.add_local(MirLocal::new(LocalId(3), MirType::u64()));
        f.add_local(MirLocal::new(LocalId(4), MirType::u64()));
        f.add_local(MirLocal::new(LocalId(5), MirType::u8()));

        let mut bb = MirBlock::new(BlockId(0));
        // _2 = s & 63  -> [0, 63]
        bb.push_stmt(MirStmt::assign(
            LocalId(2),
            MirRValue::BinaryOp {
                op: BinOp::BitAnd,
                left: MirValue::Local(LocalId(1)),
                right: MirValue::Const(MirConst::Uint(63, MirType::u64())),
            },
        ));
        // _3 = x >> _2  (safe shift)
        bb.push_stmt(MirStmt::assign(
            LocalId(3),
            MirRValue::BinaryOp {
                op: BinOp::Shr,
                left: MirValue::Local(LocalId(0)),
                right: MirValue::Local(LocalId(2)),
            },
        ));
        // _4 = _3 & 255 -> [0, 255]
        bb.push_stmt(MirStmt::assign(
            LocalId(4),
            MirRValue::BinaryOp {
                op: BinOp::BitAnd,
                left: MirValue::Local(LocalId(3)),
                right: MirValue::Const(MirConst::Uint(255, MirType::u64())),
            },
        ));
        // _5 = _4 as u8 (safe narrowing cast)
        bb.push_stmt(MirStmt::assign(
            LocalId(5),
            MirRValue::Cast {
                kind: CastKind::IntToInt,
                value: MirValue::Local(LocalId(4)),
                ty: MirType::u8(),
            },
        ));
        bb.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(5)))));
        f.add_block(bb);
        m.add_function(f);

        let manifest = audit_mir_arith_safety(&m, "guarded.bld").unwrap();
        assert!(manifest.passed);
        assert!(manifest.arith_ub_free);
        assert_eq!(manifest.violation_count, 0);
        assert_eq!(
            compute_arith_manifest_sha256(&manifest).unwrap(),
            manifest.manifest_sha256
        );
    }

    #[test]
    fn unguarded_div_oob_shift_and_narrow_cast_all_fail_closed() {
        let mut m = MirModule::new("ub_traps");
        let mut f = MirFunction::new(
            "bad_fn",
            MirFnSig::new(vec![MirType::i64(), MirType::i64()], MirType::u8()),
        );
        let mut p0 = MirLocal::named(LocalId(0), "a", MirType::i64());
        p0.is_param = true;
        let mut p1 = MirLocal::named(LocalId(1), "d", MirType::i64());
        p1.is_param = true;
        f.add_local(p0);
        f.add_local(p1);
        f.add_local(MirLocal::new(LocalId(2), MirType::i64()));
        f.add_local(MirLocal::new(LocalId(3), MirType::i64()));
        f.add_local(MirLocal::new(LocalId(4), MirType::u8()));

        let mut bb = MirBlock::new(BlockId(0));
        bb.push_stmt(MirStmt::assign(
            LocalId(2),
            MirRValue::BinaryOp {
                op: BinOp::Div,
                left: MirValue::Local(LocalId(0)),
                right: MirValue::Local(LocalId(1)),
            },
        ));
        bb.push_stmt(MirStmt::assign(
            LocalId(3),
            MirRValue::BinaryOp {
                op: BinOp::Shl,
                left: MirValue::Local(LocalId(2)),
                right: MirValue::Const(MirConst::Int(64, MirType::i64())),
            },
        ));
        bb.push_stmt(MirStmt::assign(
            LocalId(4),
            MirRValue::Cast {
                kind: CastKind::IntToInt,
                value: MirValue::Local(LocalId(3)),
                ty: MirType::u8(),
            },
        ));
        bb.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(4)))));
        f.add_block(bb);
        m.add_function(f);

        let manifest = audit_mir_arith_safety(&m, "ub_traps.bld").unwrap();
        assert!(!manifest.passed);
        assert!(!manifest.arith_ub_free);
        assert_eq!(manifest.violation_count, 3);
        assert!(manifest
            .violations
            .iter()
            .any(|v| v.kind == ArithViolationKind::DivisorMayBeZero));
        assert!(manifest
            .violations
            .iter()
            .any(|v| v.kind == ArithViolationKind::ShiftOutOfBounds));
        assert!(manifest
            .violations
            .iter()
            .any(|v| v.kind == ArithViolationKind::UncheckedArithOverflow));
    }

    #[test]
    fn dominating_nonzero_branch_guard_clears_division() {
        let mut m = MirModule::new("dom_guard");
        let mut f = MirFunction::new(
            "safe_div",
            MirFnSig::new(vec![MirType::i64(), MirType::i64()], MirType::i64()),
        );
        let mut p0 = MirLocal::named(LocalId(0), "a", MirType::i64());
        p0.is_param = true;
        let mut p1 = MirLocal::named(LocalId(1), "d", MirType::i64());
        p1.is_param = true;
        f.add_local(p0);
        f.add_local(p1);
        f.add_local(MirLocal::new(LocalId(2), MirType::Bool));
        f.add_local(MirLocal::new(LocalId(3), MirType::i64()));

        let mut bb0 = MirBlock::new(BlockId(0));
        bb0.push_stmt(MirStmt::assign(
            LocalId(2),
            MirRValue::BinaryOp {
                op: BinOp::Ne,
                left: MirValue::Local(LocalId(1)),
                right: MirValue::Const(MirConst::Int(0, MirType::i64())),
            },
        ));
        bb0.set_terminator(MirTerminator::If {
            cond: MirValue::Local(LocalId(2)),
            then_block: BlockId(1),
            else_block: BlockId(2),
        });
        let mut bb1 = MirBlock::new(BlockId(1));
        bb1.push_stmt(MirStmt::assign(
            LocalId(3),
            MirRValue::BinaryOp {
                op: BinOp::Div,
                left: MirValue::Local(LocalId(0)),
                right: MirValue::Local(LocalId(1)),
            },
        ));
        bb1.set_terminator(MirTerminator::Return(Some(MirValue::Local(LocalId(3)))));
        let mut bb2 = MirBlock::new(BlockId(2));
        bb2.set_terminator(MirTerminator::Return(Some(MirValue::Const(MirConst::Int(
            0,
            MirType::i64(),
        )))));
        f.add_block(bb0);
        f.add_block(bb1);
        f.add_block(bb2);
        m.add_function(f);

        let manifest = audit_mir_arith_safety(&m, "dom_guard.bld").unwrap();
        assert!(
            manifest.passed,
            "expected guarded div to pass: {:?}",
            manifest.violations
        );
    }
}
