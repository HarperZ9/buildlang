// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.

//! Post-superopt `-O 3` MIR & structured C lowering passes for `CBackend`.
//!
//! Invoked inside `CBackend` on a private clone of `MirModule` when `opt_level >= 3`,
//! strictly AFTER `superopt` has sealed its MIR certificate so superoptimization
//! receipts and deterministic build hashes remain 100% invariant.
//!
//! Passes:
//! 1. Exact 31-bit SWAR popcount idiom recognition (`__builtin_popcount`).
//! 2. Bottom-up in-place MIR inlining of small acyclic internal helpers (`<= 16` blocks).
//! 3. Pure trap-free boolean short-circuit diamond folding (`&&` -> `&`, `||` -> `|`).
//! 4. Equality-cascade lowering (`>= 4` arms) to `MirTerminator::Switch` jump tables.
//! 5. Module purity/inline/hot attribute inference (`always_inline`, `const`, `pure`, `hot`).
//! 6. Contiguous reducible loop recovery (`while (1)`) with mathematically proven
//!    `#pragma GCC ivdep` / `#pragma GCC unroll` hints on alias-free hoisted loops.
//! 7. Trap-safe branchless C ternary (`?:`) lowering for scalar & self-relaxation Vec diamonds.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

use super::int_range::SafeOp;
use super::vec_hoist::VecHoist;
use super::CBackend;
use crate::codegen::ir::{
    BinOp, BlockId, FloatSize, IntSize, Linkage, LocalId, MirBlock, MirConst, MirFunction,
    MirLocal, MirModule, MirPlace, MirRValue, MirSpanTable, MirStmt, MirStmtKind, MirTerminator,
    MirType, MirValue, PlaceProjection, UnaryOp,
};

/// Module-level `-O 3` function attributes and recognized hardware idioms.
#[derive(Debug, Default, Clone)]
pub(super) struct ModuleOpt3Info {
    /// `fn_name -> param_local_id` for functions proven equivalent to
    /// `(int64_t)__builtin_popcount((uint32_t)(param & 0x7FFFFFFFLL))`.
    pub(super) swar_popcnt31_fns: BTreeMap<String, LocalId>,
    /// Internal functions to mark `static inline __attribute__((always_inline))`.
    pub(super) always_inline_fns: BTreeSet<String>,
    /// Internal side-effect-free functions reading only scalar args (`__attribute__((const))`).
    pub(super) const_fns: BTreeSet<String>,
    /// Internal side-effect-free functions reading args/immutable memory (`__attribute__((pure))`).
    pub(super) pure_fns: BTreeSet<String>,
    /// Functions containing hot compute loops (`__attribute__((hot))`).
    pub(super) hot_fns: BTreeSet<String>,
}

/// Canonical counted C `for (; iv < limit; iv += step)` loop lowering info.
#[derive(Debug, Clone)]
pub(super) struct CanonicalForLoop {
    pub(super) iv: LocalId,
    pub(super) op: BinOp,
    pub(super) limit: MirValue,
    pub(super) limit_const: Option<i128>,
    pub(super) step: i128,
    pub(super) skip_hdr_stmt: usize,
    pub(super) skip_back_stmts: Vec<usize>,
}

/// Bit-exact 4x outer-loop unroll-and-jam plan for `restrict` FMA outer-product nests:
/// `for k in 0..nk { s = [alpha *] a[row_a + k]; rb = k * stride_b; for j in 0..nj { c[row_c + j] = fma(s, b[rb + j], c[row_c + j]); } }`
#[derive(Debug, Clone)]
pub(super) struct UnrollJamFma4 {
    pub(super) k_iv: LocalId,
    pub(super) k_limit: MirValue,
    pub(super) j_iv: LocalId,
    pub(super) j_limit: MirValue,
    pub(super) out_param: LocalId,
    pub(super) b_param: LocalId,
    pub(super) a_param: LocalId,
    pub(super) row_c: LocalId,
    pub(super) row_a: LocalId,
    pub(super) stride_b: MirValue,
    pub(super) alpha: Option<MirValue>,
    pub(super) use_fma: bool,
}

/// Runtime precondition check term for sound fail-closed loop bounds versioning (`-O 3`).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum LoopGuardTerm {
    /// `var >= 0`
    NonNeg(LocalId),
    /// `limit <= 0 || (uint64_t)(limit) <= bl_vn_<param>`
    LimitLeLen { limit: MirValue, param: LocalId },
    /// `limit <= 0 || (limit <= INT64_MAX - offset && (uint64_t)(limit + offset) <= bl_vn_<param>)`
    LimitPlusConstLeLen {
        limit: MirValue,
        offset: i64,
        param: LocalId,
    },
    /// `limit <= 0 || (row >= 0 && row <= INT64_MAX - limit && (uint64_t)(row + limit) <= bl_vn_<param>)`
    RowPlusLimitLeLen {
        row: LocalId,
        limit: MirValue,
        param: LocalId,
    },
    /// `limit <= 0 || (uint64_t)(idx + 1) <= bl_vn_<param>`
    ConstLtLen {
        limit: MirValue,
        idx: i64,
        param: LocalId,
    },
    /// Converging two-pointer guard: `lo >= 0 && (lo >= hi || (uint64_t)(hi) < bl_vn_<param>)`
    TwoPtrHiLtLen {
        lo: LocalId,
        hi: LocalId,
        param: LocalId,
    },
    /// Countdown guard (`while r != 1 { v[r - 1] = ...; r -= 1; }`): `r > 0 && (uint64_t)(r) <= bl_vn_<param>`
    CountdownPosLeLen { r: LocalId, param: LocalId },
}

/// Sound fail-closed loop bounds-check & overflow-check versioning plan for a 2-block
/// innermost loop (`hdr_idx + 1 == back_idx`).
#[derive(Debug, Clone)]
pub(super) struct LoopVersionPlan {
    pub(super) guards: Vec<LoopGuardTerm>,
    pub(super) fast_safe_vec_stmts: HashSet<(u32, usize)>,
    pub(super) fast_safe_vec_calls: HashSet<u32>,
    pub(super) fast_safe_ops: HashMap<(u32, usize), SafeOp>,
}

/// Structured loop descriptor for a contiguous natural loop `blocks[hdr_idx ..= back_idx]`.
#[derive(Debug, Clone)]
pub(super) struct StructuredLoop {
    pub(super) hdr_idx: usize,
    pub(super) back_idx: usize,
    pub(super) cond: MirValue,
    pub(super) then_block: BlockId,
    pub(super) else_block: BlockId,
    pub(super) ivdep: bool,
    pub(super) unroll: Option<u32>,
    pub(super) for_loop: Option<CanonicalForLoop>,
    pub(super) unroll_jam: Option<UnrollJamFma4>,
    pub(super) version: Option<LoopVersionPlan>,
}

/// Per-function structured loop table.
#[derive(Debug, Default, Clone)]
pub(super) struct FnLoopPlan {
    /// `hdr_idx -> StructuredLoop`
    pub(super) by_hdr: BTreeMap<usize, StructuredLoop>,
    /// `back_idx -> Vec<hdr_idx>` (loops closing at `back_idx`, innermost first).
    pub(super) closing_at: BTreeMap<usize, Vec<usize>>,
    /// `(block_id, stmt_idx)` for `Add`/`Sub`/`Mul` in Mersenne-sunk recurrences (`uint64_t` wrap).
    pub(super) wrapping_u64_stmts: HashSet<(u32, usize)>,
    /// `(block_id, stmt_idx) -> keep_left` for `BitAnd(expr, mask)` inner-loop masks sunk to loop exit.
    pub(super) elided_mask_keep_left: HashMap<(u32, usize), bool>,
    /// `exit_block_id -> Vec<(acc_local, mask_i64)>` to mask once on loop exit.
    pub(super) exit_masks: BTreeMap<u32, Vec<(LocalId, i64)>>,
}

const PURE_MATH_CALLS: &[&str] = &[
    "sqrt", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "exp", "exp2", "log", "log2",
    "log10", "pow", "fabs", "floor", "ceil", "round", "trunc", "fmin", "fmax", "fmod", "hypot",
    "cbrt", "abs", "fma", "fmaf", "fmal",
];

fn is_pure_math_call(name: &str) -> bool {
    PURE_MATH_CALLS.contains(&name)
        || name.starts_with("build_det_")
        || name.starts_with("intrinsic_")
}

/// Run all `-O 3` MIR transformations on `module` (mutating the clone in place)
/// and return `ModuleOpt3Info`.
pub(super) fn optimize_module_o3(module: &mut MirModule) -> ModuleOpt3Info {
    let mut info = ModuleOpt3Info::default();

    // 1. Detect 31-bit SWAR popcount functions before inlining so we keep them as
    //    `always_inline` + `const` hardware `__builtin_popcount` intrinsics.
    for func in &module.functions {
        if let Some(param_id) = detect_swar_popcount31(func) {
            info.swar_popcnt31_fns
                .insert(func.name.to_string(), param_id);
        }
    }

    // 2. Clean pure void/nop statements first, then inline small internal helpers (up to 3 bottom-up rounds).
    let total_blocks: usize = module
        .functions
        .iter()
        .filter_map(|f| f.blocks.as_ref().map(|b| b.len()))
        .sum();
    let is_massive = total_blocks > 1_500;

    for func in &mut module.functions {
        if func.blocks.is_some() && !info.swar_popcnt31_fns.contains_key(func.name.as_ref()) {
            strip_void_and_nop_stmts(func);
            let _ = thread_empty_goto_blocks(func);
            compact_and_renumber_blocks(func);
        }
    }
    inline_small_acyclic_helpers(module, &info.swar_popcnt31_fns, is_massive);

    // 3. Per-function CFG canonicalization: forward ref-deref copies, thread empty/copy
    //    trampolines, fold pure boolean short-circuits, lower >=4-arm equality chains to
    //    `MirTerminator::Switch`, and lay out natural loops contiguously.
    let max_cfg_rounds = if is_massive { 2 } else { 6 };
    for func in &mut module.functions {
        if func.blocks.is_none() || info.swar_popcnt31_fns.contains_key(func.name.as_ref()) {
            continue;
        }
        fold_trivial_ref_deref(func);
        fold_single_use_array_aggregates(func);
        strip_void_and_nop_stmts(func);
        let fn_large = is_massive && func.blocks.as_ref().is_some_and(|b| b.len() > 800);
        for _round in 0..max_cfg_rounds {
            let changed_tr = thread_empty_goto_blocks(func);
            let changed_mg = if fn_large {
                false
            } else {
                forward_merge_goto_chains(func)
            };
            let changed_bl = if fn_large {
                false
            } else {
                fold_pure_bool_short_circuits(func)
            };
            let changed_sw = if fn_large {
                false
            } else {
                lower_eq_chains_to_switch(func)
            };
            compact_and_renumber_blocks(func);
            if !changed_tr && !changed_mg && !changed_bl && !changed_sw {
                break;
            }
        }
        if !fn_large {
            reorder_blocks_loop_contiguous(func);
            let _ = thread_empty_goto_blocks(func);
            compact_and_renumber_blocks(func);
            reorder_blocks_loop_contiguous(func);
        }
    }

    // 4. Infer `always_inline`, `const`, `pure`, and `hot` function attributes.
    compute_function_attributes(module, &mut info);

    info
}

/// Recognize single-block `fn(x_in: i64) -> i64` implementing 31-bit SWAR popcount:
/// ```text
/// x0 = x_in & 0x7FFFFFFF;
/// x1 = x0 - ((x0 >> 1) & 0x55555555);
/// x2 = (x1 & 0x33333333) + ((x1 >> 2) & 0x33333333);
/// x3 = (x2 + (x2 >> 4)) & 0x0F0F0F0F;
/// // followed by either `(x3 * 0x01010101) >> 24 & 63` or `(x3 + (x3 >> 8)) + (... >> 16) & 63`
/// ```
fn detect_swar_popcount31(func: &MirFunction) -> Option<LocalId> {
    if func.linkage != Linkage::Internal
        || func.is_c_export
        || func.shader_stage.is_some()
        || func.name.as_ref() == "main"
        || !matches!(
            func.sig.ret,
            MirType::Int(crate::codegen::ir::IntSize::I64, true)
        )
    {
        return None;
    }
    let params: Vec<&MirLocal> = func.locals.iter().filter(|l| l.is_param).collect();
    if params.len() != 1
        || !matches!(
            params[0].ty,
            MirType::Int(crate::codegen::ir::IntSize::I64, true)
        )
    {
        return None;
    }
    let blocks = func.blocks.as_ref()?;
    if blocks.len() != 1 {
        return None;
    }
    let b = &blocks[0];
    let Some(MirTerminator::Return(Some(MirValue::Local(ret_id)))) = &b.terminator else {
        return None;
    };

    // Build symbolic expression DAG over single-def / sequential assignments in block 0.
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Sym {
        Param,
        Const(i128),
        Op(BinOp, Box<Sym>, Box<Sym>),
    }

    let mut env: HashMap<LocalId, Sym> = HashMap::new();
    env.insert(params[0].id, Sym::Param);
    let eval_v = |v: &MirValue, map: &HashMap<LocalId, Sym>| -> Option<Sym> {
        match v {
            MirValue::Local(id) => map.get(id).cloned(),
            MirValue::Const(MirConst::Int(c, _)) => Some(Sym::Const(*c)),
            _ => None,
        }
    };
    for st in &b.stmts {
        match &st.kind {
            MirStmtKind::Assign { dest, value } => {
                let sym = match value {
                    MirRValue::Use(v) => eval_v(v, &env)?,
                    MirRValue::BinaryOp { op, left, right } => {
                        let ls = eval_v(left, &env)?;
                        let rs = eval_v(right, &env)?;
                        Sym::Op(*op, Box::new(ls), Box::new(rs))
                    }
                    _ => return None,
                };
                env.insert(*dest, sym);
            }
            MirStmtKind::StorageLive(_) | MirStmtKind::StorageDead(_) | MirStmtKind::Nop => {}
            _ => return None,
        }
    }
    let final_sym = env.get(ret_id)?;

    fn is_const(s: &Sym, val: i128) -> bool {
        matches!(s, Sym::Const(c) if *c == val)
    }
    fn match_bitand_const(s: &Sym, mask: i128) -> Option<&Sym> {
        if let Sym::Op(BinOp::BitAnd, l, r) = s {
            if is_const(r, mask) {
                return Some(l);
            }
            if is_const(l, mask) {
                return Some(r);
            }
        }
        None
    }
    fn match_shr_const(s: &Sym, sh: i128) -> Option<&Sym> {
        if let Sym::Op(BinOp::Shr, l, r) = s {
            if is_const(r, sh) {
                return Some(l);
            }
        }
        None
    }

    // Unwrap outer `& 63` (or `& 0x3f` / `& 0x7f`).
    let pre_mask =
        match_bitand_const(final_sym, 63).or_else(|| match_bitand_const(final_sym, 127))?;

    // Unwrap horizontal byte reduction:
    // Variant A: `x4 + (x4 >> 16)` where `x4 = x3 + (x3 >> 8)`
    // Variant B: `(x3 * 16843009) >> 24`
    let x3_sym: &Sym = if let Sym::Op(BinOp::Add, l, r) = pre_mask {
        let base4 = if match_shr_const(r, 16) == Some(l.as_ref()) {
            Some(l.as_ref())
        } else if match_shr_const(l, 16) == Some(r.as_ref()) {
            Some(r.as_ref())
        } else {
            None
        }?;
        if let Sym::Op(BinOp::Add, l2, r2) = base4 {
            if match_shr_const(r2, 8) == Some(l2.as_ref()) {
                l2.as_ref()
            } else if match_shr_const(l2, 8) == Some(r2.as_ref()) {
                r2.as_ref()
            } else {
                return None;
            }
        } else {
            return None;
        }
    } else if let Some(prod) = match_shr_const(pre_mask, 24) {
        if let Sym::Op(BinOp::Mul, l, r) = prod {
            if is_const(r, 16843009) {
                l.as_ref()
            } else if is_const(l, 16843009) {
                r.as_ref()
            } else {
                return None;
            }
        } else {
            return None;
        }
    } else {
        return None;
    };

    // Match `x3 = (x2 + (x2 >> 4)) & 252645135` (`0x0F0F0F0F`).
    let x2_sum = match_bitand_const(x3_sym, 252645135)?;
    let x2_sym: &Sym = if let Sym::Op(BinOp::Add, l, r) = x2_sum {
        if match_shr_const(r, 4) == Some(l.as_ref()) {
            l.as_ref()
        } else if match_shr_const(l, 4) == Some(r.as_ref()) {
            r.as_ref()
        } else {
            return None;
        }
    } else {
        return None;
    };

    // Match `x2 = (x1 & 858993459) + ((x1 >> 2) & 858993459)` (`0x33333333`).
    let Sym::Op(BinOp::Add, p_left, p_right) = x2_sym else {
        return None;
    };
    fn check_nibble_pair<'a>(a: &'a Sym, b: &'a Sym) -> Option<&'a Sym> {
        let a_inner = match_bitand_const(a, 858993459)?;
        let b_inner = match_bitand_const(b, 858993459)?;
        let b_unshifted = match_shr_const(b_inner, 2)?;
        (a_inner == b_unshifted).then_some(a_inner)
    }
    let x1_sym =
        check_nibble_pair(p_left, p_right).or_else(|| check_nibble_pair(p_right, p_left))?;

    // Match `x1 = x0 - ((x0 >> 1) & 1431655765)` (`0x55555555`).
    let Sym::Op(BinOp::Sub, x0_cand, sub_rhs) = x1_sym else {
        return None;
    };
    let sub_inner = match_bitand_const(sub_rhs, 1431655765)?;
    let sub_unshifted = match_shr_const(sub_inner, 1)?;
    if x0_cand.as_ref() != sub_unshifted {
        return None;
    }

    // Match `x0 = Param & 2147483647` (`0x7FFFFFFF`).
    let param_sym = match_bitand_const(x0_cand, 2147483647)?;
    if *param_sym == Sym::Param {
        Some(params[0].id)
    } else {
        None
    }
}

fn compute_backedges_simple(blocks: &[MirBlock]) -> HashSet<(usize, usize)> {
    let mut backedges = HashSet::new();
    let n = blocks.len();
    if n == 0 {
        return backedges;
    }
    let bidx: HashMap<u32, usize> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id.0, i))
        .collect();
    let mut color = vec![0u8; n];
    let succs = |bi: usize| -> Vec<usize> {
        let mut out = Vec::new();
        let mut push = |id: u32| {
            if let Some(&ti) = bidx.get(&id) {
                out.push(ti);
            }
        };
        match &blocks[bi].terminator {
            Some(MirTerminator::Goto(t)) => push(t.0),
            Some(MirTerminator::If {
                then_block,
                else_block,
                ..
            }) => {
                push(then_block.0);
                push(else_block.0);
            }
            Some(MirTerminator::Call {
                target: Some(t), ..
            }) => push(t.0),
            Some(MirTerminator::Switch {
                targets, default, ..
            }) => {
                for (_, t) in targets {
                    push(t.0);
                }
                push(default.0);
            }
            Some(MirTerminator::Drop { target, .. })
            | Some(MirTerminator::Assert { target, .. }) => push(target.0),
            _ => {}
        }
        out
    };
    let mut stack = vec![(0usize, succs(0), 0usize)];
    color[0] = 1;
    while let Some((u, ch, idx)) = stack.last_mut() {
        if *idx < ch.len() {
            let v = ch[*idx];
            *idx += 1;
            let uv = *u;
            if color[v] == 1 {
                backedges.insert((uv, v));
            } else if color[v] == 0 {
                color[v] = 1;
                stack.push((v, succs(v), 0));
            }
        } else {
            let uv = *u;
            color[uv] = 2;
            stack.pop();
        }
    }
    backedges
}

fn is_inlineable_acyclic_callee(f: &MirFunction, swar_fns: &BTreeMap<String, LocalId>) -> bool {
    if f.linkage != Linkage::Internal
        || f.is_c_export
        || f.shader_stage.is_some()
        || f.sig.is_variadic
        || f.name.as_ref() == "main"
        || swar_fns.contains_key(f.name.as_ref())
    {
        return false;
    }
    if matches!(f.sig.ret, MirType::Array(..))
        || f.locals.iter().any(|l| matches!(l.ty, MirType::Array(..)))
    {
        return false;
    }
    let Some(blocks) = &f.blocks else {
        return false;
    };
    if blocks.is_empty() || blocks.len() > 44 {
        return false;
    }
    let has_backedges = !compute_backedges_simple(blocks).is_empty();
    if has_backedges && blocks.len() > 16 {
        return false;
    }
    for b in blocks {
        for st in &b.stmts {
            if matches!(
                st.kind,
                MirStmtKind::StorageLive(_)
                    | MirStmtKind::StorageDead(_)
                    | MirStmtKind::WorkgroupBarrier
            ) {
                return false;
            }
        }
        match &b.terminator {
            Some(MirTerminator::Drop { .. }) | Some(MirTerminator::Assert { .. }) | None => {
                return false;
            }
            Some(MirTerminator::Call { func: callee, .. }) => {
                // Do not inline self-recursive calls or printing calls; cyclic leaf helpers
                // may only call non-resizing `build_hvec_get_*` / `build_hvec_set_*` / `build_hvec_len`.
                let Some(cn) = CBackend::callee_name(callee) else {
                    return false;
                };
                if cn == f.name.as_ref()
                    || matches!(cn, "println" | "print" | "eprintln" | "eprint")
                {
                    return false;
                }
                if has_backedges
                    && !(cn.starts_with("build_hvec_get_")
                        || cn.starts_with("build_hvec_set_")
                        || cn == "build_hvec_len")
                {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

fn remap_local(id: LocalId, offset: u32) -> LocalId {
    LocalId(id.0 + offset)
}

fn remap_place(place: &MirPlace, offset: u32) -> MirPlace {
    MirPlace {
        local: remap_local(place.local, offset),
        projections: place
            .projections
            .iter()
            .map(|p| match p {
                PlaceProjection::Index(ix) => PlaceProjection::Index(remap_local(*ix, offset)),
                other => other.clone(),
            })
            .collect(),
    }
}

fn remap_value(val: &MirValue, offset: u32) -> MirValue {
    match val {
        MirValue::Local(id) => MirValue::Local(remap_local(*id, offset)),
        other => other.clone(),
    }
}

fn remap_rvalue(rv: &MirRValue, offset: u32) -> MirRValue {
    match rv {
        MirRValue::Use(v) => MirRValue::Use(remap_value(v, offset)),
        MirRValue::BinaryOp { op, left, right } => MirRValue::BinaryOp {
            op: *op,
            left: remap_value(left, offset),
            right: remap_value(right, offset),
        },
        MirRValue::UnaryOp { op, operand } => MirRValue::UnaryOp {
            op: *op,
            operand: remap_value(operand, offset),
        },
        MirRValue::Ref { is_mut, place } => MirRValue::Ref {
            is_mut: *is_mut,
            place: remap_place(place, offset),
        },
        MirRValue::AddressOf { is_mut, place } => MirRValue::AddressOf {
            is_mut: *is_mut,
            place: remap_place(place, offset),
        },
        MirRValue::AddressOfGlobal { is_mut, name } => MirRValue::AddressOfGlobal {
            is_mut: *is_mut,
            name: name.clone(),
        },
        MirRValue::Cast { kind, value, ty } => MirRValue::Cast {
            kind: *kind,
            value: remap_value(value, offset),
            ty: ty.clone(),
        },
        MirRValue::Aggregate { kind, operands } => MirRValue::Aggregate {
            kind: kind.clone(),
            operands: operands.iter().map(|o| remap_value(o, offset)).collect(),
        },
        MirRValue::Repeat { value, count } => MirRValue::Repeat {
            value: remap_value(value, offset),
            count: *count,
        },
        MirRValue::Discriminant(p) => MirRValue::Discriminant(remap_place(p, offset)),
        MirRValue::Len(p) => MirRValue::Len(remap_place(p, offset)),
        MirRValue::NullaryOp(op, ty) => MirRValue::NullaryOp(*op, ty.clone()),
        MirRValue::FieldAccess {
            base,
            field_name,
            field_ty,
        } => MirRValue::FieldAccess {
            base: remap_value(base, offset),
            field_name: field_name.clone(),
            field_ty: field_ty.clone(),
        },
        MirRValue::VariantField {
            base,
            variant_name,
            field_index,
            field_ty,
        } => MirRValue::VariantField {
            base: remap_value(base, offset),
            variant_name: variant_name.clone(),
            field_index: *field_index,
            field_ty: field_ty.clone(),
        },
        MirRValue::IndexAccess {
            base,
            index,
            elem_ty,
        } => MirRValue::IndexAccess {
            base: remap_value(base, offset),
            index: remap_value(index, offset),
            elem_ty: elem_ty.clone(),
        },
        MirRValue::Deref { ptr, pointee_ty } => MirRValue::Deref {
            ptr: remap_value(ptr, offset),
            pointee_ty: pointee_ty.clone(),
        },
        MirRValue::TextureSample {
            texture,
            sampler,
            coords,
        } => MirRValue::TextureSample {
            texture: remap_value(texture, offset),
            sampler: remap_value(sampler, offset),
            coords: remap_value(coords, offset),
        },
    }
}

fn remap_stmt(stmt: &MirStmt, offset: u32) -> MirStmt {
    let kind = match &stmt.kind {
        MirStmtKind::Assign { dest, value } => MirStmtKind::Assign {
            dest: remap_local(*dest, offset),
            value: remap_rvalue(value, offset),
        },
        MirStmtKind::DerefAssign { ptr, value } => MirStmtKind::DerefAssign {
            ptr: remap_local(*ptr, offset),
            value: remap_rvalue(value, offset),
        },
        MirStmtKind::FieldDerefAssign {
            ptr,
            field_name,
            value,
        } => MirStmtKind::FieldDerefAssign {
            ptr: remap_local(*ptr, offset),
            field_name: field_name.clone(),
            value: remap_rvalue(value, offset),
        },
        MirStmtKind::FieldAssign {
            base,
            field_name,
            value,
        } => MirStmtKind::FieldAssign {
            base: remap_local(*base, offset),
            field_name: field_name.clone(),
            value: remap_rvalue(value, offset),
        },
        MirStmtKind::IndexStore {
            base,
            index,
            elem_ty,
            value,
        } => MirStmtKind::IndexStore {
            base: remap_value(base, offset),
            index: remap_value(index, offset),
            elem_ty: elem_ty.clone(),
            value: remap_rvalue(value, offset),
        },
        MirStmtKind::GlobalStore { name, value } => MirStmtKind::GlobalStore {
            name: name.clone(),
            value: remap_rvalue(value, offset),
        },
        MirStmtKind::WorkgroupBarrier => MirStmtKind::WorkgroupBarrier,
        MirStmtKind::StorageLive(l) => MirStmtKind::StorageLive(remap_local(*l, offset)),
        MirStmtKind::StorageDead(l) => MirStmtKind::StorageDead(remap_local(*l, offset)),
        MirStmtKind::Nop => MirStmtKind::Nop,
    };
    MirStmt { kind }
}

fn inline_small_acyclic_helpers(
    module: &mut MirModule,
    swar_fns: &BTreeMap<String, LocalId>,
    is_massive: bool,
) {
    let max_rounds = if is_massive { 1 } else { 3 };
    let caller_cap = if is_massive { 96 } else { 360 };
    for _round in 0..max_rounds {
        // Snapshot currently inlineable leaf/DAG callees whose own bodies have no calls to other inlineable callees
        // (or inline bottom-up so inner helpers expand first).
        let inlineable: BTreeMap<String, MirFunction> = module
            .functions
            .iter()
            .filter(|f| {
                (!is_massive || f.blocks.as_ref().is_some_and(|b| b.len() <= 4))
                    && is_inlineable_acyclic_callee(f, swar_fns)
            })
            .map(|f| (f.name.to_string(), f.clone()))
            .collect();
        if inlineable.is_empty() {
            break;
        }

        let mut any_inlined = false;
        for func in &mut module.functions {
            if func.blocks.is_none() || swar_fns.contains_key(func.name.as_ref()) {
                continue;
            }
            let fname = func.name.to_string();
            let mut cur_blocks = func.blocks.take().unwrap();
            let mut max_bb_id = cur_blocks.iter().map(|b| b.id.0).max().unwrap_or(0);
            let mut next_blocks: Vec<MirBlock> = Vec::with_capacity(cur_blocks.len());
            let mut changed_fn = false;

            for mut blk in cur_blocks.drain(..) {
                if next_blocks.len() > caller_cap {
                    next_blocks.push(blk);
                    continue;
                }
                let inline_call = match &blk.terminator {
                    Some(MirTerminator::Call {
                        func: callee_val,
                        args,
                        dest,
                        target: Some(ret_target),
                        ..
                    }) => CBackend::callee_name(callee_val)
                        .filter(|&cn| cn != fname)
                        .and_then(|cn| inlineable.get(cn))
                        .and_then(|callee_fn| {
                            let param_ids: Vec<LocalId> = callee_fn
                                .locals
                                .iter()
                                .filter(|l| l.is_param)
                                .map(|l| l.id)
                                .collect();
                            let c_blocks = callee_fn.blocks.as_ref()?;
                            let args_match = param_ids.len() == args.len()
                                && param_ids.iter().zip(args.iter()).all(|(pid, arg)| {
                                    let Some(p_ty) =
                                        callee_fn.locals.get(pid.0 as usize).map(|l| &l.ty)
                                    else {
                                        return false;
                                    };
                                    match arg {
                                        MirValue::Local(aid) => func
                                            .locals
                                            .get(aid.0 as usize)
                                            .is_some_and(|l| &l.ty == p_ty),
                                        MirValue::Const(
                                            MirConst::Int(_, ty)
                                            | MirConst::Uint(_, ty)
                                            | MirConst::Float(_, ty),
                                        ) => ty == p_ty,
                                        MirValue::Const(MirConst::Bool(_)) => {
                                            matches!(p_ty, MirType::Bool)
                                        }
                                        MirValue::Const(MirConst::Unit) => {
                                            matches!(p_ty, MirType::Void)
                                        }
                                        _ => false,
                                    }
                                });
                            let ret_matches = dest.is_none_or(|d| {
                                func.locals
                                    .get(d.0 as usize)
                                    .is_some_and(|l| l.ty == callee_fn.sig.ret)
                            });
                            if args_match
                                && ret_matches
                                && next_blocks.len() + c_blocks.len() <= caller_cap
                            {
                                Some((
                                    callee_fn.clone(),
                                    param_ids,
                                    args.clone(),
                                    *dest,
                                    *ret_target,
                                ))
                            } else {
                                None
                            }
                        }),
                    _ => None,
                };

                let Some((callee_fn, param_ids, call_args, call_dest, ret_target)) = inline_call
                else {
                    next_blocks.push(blk);
                    continue;
                };

                // Allocate remapped locals in `func.locals` as unnamed MIR temporaries.
                let local_offset = func.locals.len() as u32;
                for cl in &callee_fn.locals {
                    let new_id = LocalId(local_offset + cl.id.0);
                    debug_assert_eq!(new_id.0 as usize, func.locals.len());
                    func.locals.push(MirLocal {
                        id: new_id,
                        name: None,
                        ty: cl.ty.clone(),
                        is_mut: true,
                        is_param: false,
                        annotations: cl.annotations.clone(),
                    });
                }

                let c_blocks = callee_fn.blocks.as_ref().unwrap();
                let mut bb_map: HashMap<u32, BlockId> = HashMap::new();
                for cb in c_blocks {
                    max_bb_id += 1;
                    bb_map.insert(cb.id.0, BlockId(max_bb_id));
                }

                // Bind call arguments into remapped parameter locals at the end of `blk`.
                for (pid, arg_val) in param_ids.iter().zip(call_args.into_iter()) {
                    blk.stmts.push(MirStmt::assign(
                        remap_local(*pid, local_offset),
                        MirRValue::Use(arg_val),
                    ));
                }
                let entry_mapped = bb_map[&c_blocks[0].id.0];
                blk.terminator = Some(MirTerminator::Goto(entry_mapped));
                next_blocks.push(blk);

                // Splice remapped callee blocks immediately in-place so enclosing loops stay contiguous!
                for cb in c_blocks {
                    let mut new_stmts: Vec<MirStmt> = cb
                        .stmts
                        .iter()
                        .map(|s| remap_stmt(s, local_offset))
                        .collect();
                    let new_term = match &cb.terminator {
                        Some(MirTerminator::Goto(t)) => Some(MirTerminator::Goto(bb_map[&t.0])),
                        Some(MirTerminator::If {
                            cond,
                            then_block,
                            else_block,
                        }) => Some(MirTerminator::If {
                            cond: remap_value(cond, local_offset),
                            then_block: bb_map[&then_block.0],
                            else_block: bb_map[&else_block.0],
                        }),
                        Some(MirTerminator::Switch {
                            value,
                            targets,
                            default,
                        }) => Some(MirTerminator::Switch {
                            value: remap_value(value, local_offset),
                            targets: targets
                                .iter()
                                .map(|(c, t)| (c.clone(), bb_map[&t.0]))
                                .collect(),
                            default: bb_map[&default.0],
                        }),
                        Some(MirTerminator::Call {
                            func: cf,
                            args: cargs,
                            dest: cdest,
                            target: ctarget,
                            unwind,
                        }) => Some(MirTerminator::Call {
                            func: remap_value(cf, local_offset),
                            args: cargs.iter().map(|a| remap_value(a, local_offset)).collect(),
                            dest: cdest.map(|d| remap_local(d, local_offset)),
                            target: ctarget.map(|t| bb_map[&t.0]),
                            unwind: unwind.map(|u| bb_map[&u.0]),
                        }),
                        Some(MirTerminator::Return(rv_opt)) => {
                            if let (Some(d), Some(rv)) = (call_dest, rv_opt) {
                                new_stmts.push(MirStmt::assign(
                                    d,
                                    MirRValue::Use(remap_value(rv, local_offset)),
                                ));
                            }
                            Some(MirTerminator::Goto(ret_target))
                        }
                        _ => unreachable!(),
                    };
                    next_blocks.push(MirBlock {
                        id: bb_map[&cb.id.0],
                        label: None,
                        stmts: new_stmts,
                        terminator: new_term,
                    });
                }

                changed_fn = true;
                any_inlined = true;
            }

            func.blocks = Some(next_blocks);
            if changed_fn {
                func.spans = MirSpanTable::default();
                compact_and_renumber_blocks(func);
            }
        }

        if !any_inlined {
            break;
        }
    }
}

/// Remove unreachable basic blocks and renumber `BlockId`s canonically `0..blocks.len()`.
fn compact_and_renumber_blocks(func: &mut MirFunction) {
    let Some(blocks) = func.blocks.take() else {
        return;
    };
    if blocks.is_empty() {
        func.blocks = Some(blocks);
        return;
    }
    let bidx: HashMap<u32, usize> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id.0, i))
        .collect();
    let mut reachable = vec![false; blocks.len()];
    let mut q = VecDeque::new();
    reachable[0] = true;
    q.push_back(0usize);
    while let Some(bi) = q.pop_front() {
        let mut visit = |id: u32| {
            if let Some(&ti) = bidx.get(&id) {
                if !reachable[ti] {
                    reachable[ti] = true;
                    q.push_back(ti);
                }
            }
        };
        match &blocks[bi].terminator {
            Some(MirTerminator::Goto(t)) => visit(t.0),
            Some(MirTerminator::If {
                then_block,
                else_block,
                ..
            }) => {
                visit(then_block.0);
                visit(else_block.0);
            }
            Some(MirTerminator::Switch {
                targets, default, ..
            }) => {
                for (_, t) in targets {
                    visit(t.0);
                }
                visit(default.0);
            }
            Some(MirTerminator::Call { target, unwind, .. }) => {
                if let Some(t) = target {
                    visit(t.0);
                }
                if let Some(u) = unwind {
                    visit(u.0);
                }
            }
            Some(MirTerminator::Drop { target, unwind, .. }) => {
                visit(target.0);
                if let Some(u) = unwind {
                    visit(u.0);
                }
            }
            Some(MirTerminator::Assert { target, .. }) => visit(target.0),
            _ => {}
        }
    }

    let mut id_map: HashMap<u32, BlockId> = HashMap::new();
    let mut kept: Vec<MirBlock> = Vec::with_capacity(blocks.len());
    for (bi, b) in blocks.into_iter().enumerate() {
        if reachable[bi] {
            let new_id = BlockId(kept.len() as u32);
            id_map.insert(b.id.0, new_id);
            kept.push(b);
        }
    }
    let map_bb = |b: &BlockId| -> BlockId { id_map.get(&b.0).copied().unwrap_or(*b) };
    for b in &mut kept {
        b.id = map_bb(&b.id);
        if let Some(term) = &mut b.terminator {
            match term {
                MirTerminator::Goto(t) => *t = map_bb(t),
                MirTerminator::If {
                    then_block,
                    else_block,
                    ..
                } => {
                    *then_block = map_bb(then_block);
                    *else_block = map_bb(else_block);
                }
                MirTerminator::Switch {
                    targets, default, ..
                } => {
                    for (_, t) in targets {
                        *t = map_bb(t);
                    }
                    *default = map_bb(default);
                }
                MirTerminator::Call { target, unwind, .. } => {
                    if let Some(t) = target {
                        *t = map_bb(t);
                    }
                    if let Some(u) = unwind {
                        *u = map_bb(u);
                    }
                }
                MirTerminator::Drop { target, unwind, .. } => {
                    *target = map_bb(target);
                    if let Some(u) = unwind {
                        *u = map_bb(u);
                    }
                }
                MirTerminator::Assert { target, .. } => {
                    *target = map_bb(target);
                }
                _ => {}
            }
        }
    }
    func.blocks = Some(kept);
}

/// Forward `*(&vec_local)` (`Deref(Ref(vec_local))`) directly to `Use(vec_local)` for
/// `Ptr(Vec)` reference temporaries created by inlining `fn(&Vec<T>)` / `fn(&mut Vec<T>)`,
/// and remove dead `Ref` assignments so `vec_local` is no longer marked address-taken.
/// Eliminate redundant stack-array temporaries created by `[elem; N]` (`ArrayRepeat`):
/// `_tmp = Aggregate(Array, ...); dest = Use(Local(_tmp));` -> `dest = Aggregate(Array, ...);`
/// when `_tmp` is a non-param local with exactly 1 def and 1 use in the function.
fn fold_single_use_array_aggregates(func: &mut MirFunction) {
    let Some(blocks) = &mut func.blocks else {
        return;
    };
    let array_locals: HashSet<LocalId> = func
        .locals
        .iter()
        .filter(|l| !l.is_param && matches!(l.ty, MirType::Array(_, _)))
        .map(|l| l.id)
        .collect();
    if array_locals.is_empty() {
        return;
    }

    let mut def_counts: HashMap<LocalId, usize> = HashMap::new();
    let mut use_counts: HashMap<LocalId, usize> = HashMap::new();
    let bump_val = |v: &MirValue, map: &mut HashMap<LocalId, usize>| {
        if let MirValue::Local(id) = v {
            if array_locals.contains(id) {
                *map.entry(*id).or_insert(0) += 1;
            }
        }
    };
    let bump_rval = |rv: &MirRValue, map: &mut HashMap<LocalId, usize>| match rv {
        MirRValue::Use(v)
        | MirRValue::UnaryOp { operand: v, .. }
        | MirRValue::Cast { value: v, .. }
        | MirRValue::Deref { ptr: v, .. }
        | MirRValue::FieldAccess { base: v, .. }
        | MirRValue::VariantField { base: v, .. }
        | MirRValue::Repeat { value: v, .. } => bump_val(v, map),
        MirRValue::BinaryOp { left, right, .. } => {
            bump_val(left, map);
            bump_val(right, map);
        }
        MirRValue::Ref { place, .. }
        | MirRValue::AddressOf { place, .. }
        | MirRValue::Len(place)
        | MirRValue::Discriminant(place) => {
            if array_locals.contains(&place.local) {
                *map.entry(place.local).or_insert(0) += 10;
            }
        }
        MirRValue::Aggregate { operands, .. } => {
            for op in operands {
                bump_val(op, map);
            }
        }
        MirRValue::IndexAccess { base, index, .. } => {
            bump_val(base, map);
            bump_val(index, map);
        }
        MirRValue::TextureSample {
            texture,
            sampler,
            coords,
        } => {
            bump_val(texture, map);
            bump_val(sampler, map);
            bump_val(coords, map);
        }
        MirRValue::AddressOfGlobal { .. } | MirRValue::NullaryOp(..) => {}
    };

    for b in blocks.iter() {
        for st in &b.stmts {
            match &st.kind {
                MirStmtKind::Assign { dest, value } => {
                    if array_locals.contains(dest) {
                        *def_counts.entry(*dest).or_insert(0) += 1;
                    }
                    bump_rval(value, &mut use_counts);
                }
                MirStmtKind::DerefAssign { ptr, value } => {
                    if array_locals.contains(ptr) {
                        *use_counts.entry(*ptr).or_insert(0) += 10;
                    }
                    bump_rval(value, &mut use_counts);
                }
                MirStmtKind::FieldDerefAssign { ptr, value, .. } => {
                    if array_locals.contains(ptr) {
                        *use_counts.entry(*ptr).or_insert(0) += 10;
                    }
                    bump_rval(value, &mut use_counts);
                }
                MirStmtKind::FieldAssign { base, value, .. } => {
                    if array_locals.contains(base) {
                        *use_counts.entry(*base).or_insert(0) += 10;
                    }
                    bump_rval(value, &mut use_counts);
                }
                MirStmtKind::GlobalStore { value, .. } => {
                    bump_rval(value, &mut use_counts);
                }
                MirStmtKind::IndexStore {
                    base, index, value, ..
                } => {
                    bump_val(base, &mut use_counts);
                    bump_val(index, &mut use_counts);
                    bump_rval(value, &mut use_counts);
                }
                MirStmtKind::StorageLive(_)
                | MirStmtKind::StorageDead(_)
                | MirStmtKind::WorkgroupBarrier
                | MirStmtKind::Nop => {}
            }
        }
        if let Some(term) = &b.terminator {
            match term {
                MirTerminator::Return(Some(v)) => bump_val(v, &mut use_counts),
                MirTerminator::If { cond, .. } => bump_val(cond, &mut use_counts),
                MirTerminator::Switch { value, .. } => bump_val(value, &mut use_counts),
                MirTerminator::Call {
                    func: f,
                    args,
                    dest,
                    ..
                } => {
                    bump_val(f, &mut use_counts);
                    for a in args {
                        bump_val(a, &mut use_counts);
                    }
                    if let Some(d) = dest {
                        if array_locals.contains(d) {
                            *def_counts.entry(*d).or_insert(0) += 10;
                        }
                    }
                }
                MirTerminator::Drop { place, .. } => {
                    if array_locals.contains(&place.local) {
                        *use_counts.entry(place.local).or_insert(0) += 10;
                    }
                }
                MirTerminator::Assert { cond, .. } => bump_val(cond, &mut use_counts),
                _ => {}
            }
        }
    }

    for b in blocks.iter_mut() {
        let mut i = 0;
        while i + 1 < b.stmts.len() {
            let can_fold = match (&b.stmts[i].kind, &b.stmts[i + 1].kind) {
                (
                    MirStmtKind::Assign {
                        dest: tmp,
                        value:
                            MirRValue::Aggregate {
                                kind: crate::codegen::ir::AggregateKind::Array(_),
                                ..
                            },
                    },
                    MirStmtKind::Assign {
                        dest: dst,
                        value: MirRValue::Use(MirValue::Local(tmp2)),
                    },
                ) => {
                    tmp == tmp2
                        && tmp != dst
                        && array_locals.contains(tmp)
                        && def_counts.get(tmp) == Some(&1)
                        && use_counts.get(tmp) == Some(&1)
                }
                _ => false,
            };
            if can_fold {
                let old_first = std::mem::replace(&mut b.stmts[i].kind, MirStmtKind::Nop);
                if let (
                    MirStmtKind::Assign { value: agg_val, .. },
                    MirStmtKind::Assign { dest: dst_id, .. },
                ) = (old_first, &b.stmts[i + 1].kind)
                {
                    let dst = *dst_id;
                    b.stmts[i + 1].kind = MirStmtKind::Assign {
                        dest: dst,
                        value: agg_val,
                    };
                }
                i += 2;
            } else {
                i += 1;
            }
        }
    }
}

fn fold_trivial_ref_deref(func: &mut MirFunction) {
    let Some(blocks) = &mut func.blocks else {
        return;
    };
    let is_vec_ptr: HashSet<LocalId> = func
        .locals
        .iter()
        .filter(
            |l| matches!(&l.ty, MirType::Ptr(inner) if matches!(inner.as_ref(), MirType::Vec(_))),
        )
        .map(|l| l.id)
        .collect();
    if is_vec_ptr.is_empty() {
        return;
    }

    let mut ref_target: HashMap<LocalId, Option<LocalId>> = HashMap::new();
    let mut ptr_param_target: HashMap<LocalId, Option<LocalId>> = HashMap::new();
    let mut poisoned: HashSet<LocalId> = HashSet::new();
    for &p in &is_vec_ptr {
        if func.locals.get(p.0 as usize).is_some_and(|l| l.is_param) {
            ptr_param_target.insert(p, Some(p));
        }
    }

    for _pass in 0..4 {
        for b in blocks.iter() {
            for st in &b.stmts {
                match &st.kind {
                    MirStmtKind::Assign { dest, value } if is_vec_ptr.contains(dest) => {
                        if func.locals.get(dest.0 as usize).is_some_and(|l| l.is_param) {
                            poisoned.insert(*dest);
                            continue;
                        }
                        let resolved = match value {
                            MirRValue::Ref { place, .. } | MirRValue::AddressOf { place, .. }
                                if place.projections.is_empty() =>
                            {
                                Some(place.local)
                            }
                            MirRValue::Use(MirValue::Local(src)) if is_vec_ptr.contains(src) => {
                                ref_target.get(src).copied().flatten()
                            }
                            _ => None,
                        };
                        let resolved_param = match value {
                            MirRValue::Use(MirValue::Local(src)) if is_vec_ptr.contains(src) => {
                                ptr_param_target.get(src).copied().flatten()
                            }
                            _ => None,
                        };
                        if let Some(pp) = resolved_param {
                            if let Some(prev) = ptr_param_target.get(dest) {
                                if *prev != Some(pp) {
                                    poisoned.insert(*dest);
                                }
                            } else {
                                ptr_param_target.insert(*dest, Some(pp));
                            }
                        } else {
                            match resolved {
                                Some(v) => {
                                    if let Some(prev) = ref_target.get(dest) {
                                        if *prev != Some(v) {
                                            poisoned.insert(*dest);
                                        }
                                    } else {
                                        ref_target.insert(*dest, Some(v));
                                    }
                                }
                                None => {
                                    poisoned.insert(*dest);
                                }
                            }
                        }
                    }
                    MirStmtKind::DerefAssign { ptr, .. }
                    | MirStmtKind::FieldDerefAssign { ptr, .. } => {
                        poisoned.insert(*ptr);
                    }
                    _ => {}
                }
            }
            if let Some(MirTerminator::Call { args, dest, .. }) = &b.terminator {
                for a in args {
                    if let MirValue::Local(id) = a {
                        if is_vec_ptr.contains(id) {
                            poisoned.insert(*id);
                        }
                    }
                }
                if let Some(d) = dest {
                    if is_vec_ptr.contains(d) {
                        poisoned.insert(*d);
                    }
                }
            }
        }
    }
    for p in &poisoned {
        ref_target.remove(p);
        ptr_param_target.remove(p);
    }
    let valid_refs: HashMap<LocalId, LocalId> = ref_target
        .into_iter()
        .filter_map(|(k, v)| v.map(|t| (k, t)))
        .collect();
    let valid_param_ptrs: HashMap<LocalId, LocalId> = ptr_param_target
        .into_iter()
        .filter_map(|(k, v)| v.filter(|&t| t != k).map(|t| (k, t)))
        .collect();
    if valid_refs.is_empty() && valid_param_ptrs.is_empty() {
        return;
    }

    let mut rewrote = false;
    for b in blocks.iter_mut() {
        for st in &mut b.stmts {
            if let MirStmtKind::Assign { value, .. } = &mut st.kind {
                if let MirRValue::Deref {
                    ptr: MirValue::Local(pid),
                    pointee_ty,
                } = value
                {
                    if let Some(&vec_id) = valid_refs.get(pid) {
                        *value = MirRValue::Use(MirValue::Local(vec_id));
                        rewrote = true;
                    } else if let Some(&param_ptr_id) = valid_param_ptrs.get(pid) {
                        *value = MirRValue::Deref {
                            ptr: MirValue::Local(param_ptr_id),
                            pointee_ty: pointee_ty.clone(),
                        };
                        rewrote = true;
                    }
                }
            }
        }
    }
    if !rewrote {
        return;
    }

    // Drop now-unused `ptr = &vec` / `ptr2 = ptr` statements (reverse pass handles copy chains).
    for _clean in 0..3 {
        let used = collect_local_uses_outside_blocks(blocks, &[]);
        let mut dropped = false;
        for b in blocks.iter_mut() {
            let before = b.stmts.len();
            b.stmts.retain(|st| match &st.kind {
                MirStmtKind::Assign { dest, .. }
                    if (valid_refs.contains_key(dest) || valid_param_ptrs.contains_key(dest))
                        && !used.contains(dest) =>
                {
                    false
                }
                _ => true,
            });
            if b.stmts.len() != before {
                dropped = true;
            }
        }
        if !dropped {
            break;
        }
    }
}

/// Drop pure `MirType::Void` / `MirConst::Unit` / `Nop` assignments that emit zero C code
/// so empty statement-level `if/else` join blocks thread cleanly.
fn strip_void_and_nop_stmts(func: &mut MirFunction) {
    let Some(blocks) = &mut func.blocks else {
        return;
    };
    let locals = &func.locals;
    for b in blocks.iter_mut() {
        b.stmts.retain(|st| match &st.kind {
            MirStmtKind::Nop => false,
            MirStmtKind::Assign { dest, value } => {
                let dest_void = locals
                    .get(dest.0 as usize)
                    .is_some_and(|l| matches!(l.ty, MirType::Void));
                let src_void = match value {
                    MirRValue::Use(MirValue::Const(MirConst::Unit)) => true,
                    MirRValue::Use(MirValue::Local(src)) => locals
                        .get(src.0 as usize)
                        .is_some_and(|l| matches!(l.ty, MirType::Void)),
                    MirRValue::Aggregate { operands, .. } if dest_void && operands.is_empty() => {
                        true
                    }
                    _ => false,
                };
                !(dest_void || src_void)
            }
            _ => true,
        });
    }
}

/// Redirect edges targeting empty `Goto(next)` trampoline blocks directly to `next`.
fn thread_empty_goto_blocks(func: &mut MirFunction) -> bool {
    let Some(blocks) = &mut func.blocks else {
        return false;
    };
    if blocks.len() <= 1 {
        return false;
    }
    let entry_id = blocks[0].id;
    let mut jump_to: HashMap<u32, BlockId> = HashMap::new();
    for b in blocks.iter().skip(1) {
        if b.id != entry_id && b.label.is_none() && b.stmts.is_empty() {
            if let Some(MirTerminator::Goto(next)) = &b.terminator {
                if *next != b.id {
                    jump_to.insert(b.id.0, *next);
                }
            }
        }
    }
    if jump_to.is_empty() {
        return false;
    }

    let resolve = |start: BlockId| -> BlockId {
        let mut cur = start;
        for _ in 0..12 {
            if let Some(&nxt) = jump_to.get(&cur.0) {
                if nxt == start || nxt == cur {
                    break;
                }
                cur = nxt;
            } else {
                break;
            }
        }
        cur
    };

    let mut changed = false;
    for b in blocks.iter_mut() {
        let mut upd = |slot: &mut BlockId| {
            let r = resolve(*slot);
            if r != *slot {
                *slot = r;
                changed = true;
            }
        };
        match &mut b.terminator {
            Some(MirTerminator::Goto(t)) => upd(t),
            Some(MirTerminator::If {
                then_block,
                else_block,
                ..
            }) => {
                upd(then_block);
                upd(else_block);
            }
            Some(MirTerminator::Switch {
                targets, default, ..
            }) => {
                for (_, t) in targets {
                    upd(t);
                }
                upd(default);
            }
            Some(MirTerminator::Call { target, unwind, .. }) => {
                if let Some(t) = target {
                    upd(t);
                }
                if let Some(u) = unwind {
                    upd(u);
                }
            }
            Some(MirTerminator::Drop { target, unwind, .. }) => {
                upd(target);
                if let Some(u) = unwind {
                    upd(u);
                }
            }
            Some(MirTerminator::Assert { target, .. }) => upd(target),
            _ => {}
        }
    }
    changed
}

/// Merge linear `Goto(succ)` chains (`in_deg[succ] == 1`) and forward single-copy
/// `if/else` join blocks (`succ: d_outer = d_inner; goto join;`) into their arms.
fn forward_merge_goto_chains(func: &mut MirFunction) -> bool {
    let Some(blocks) = &mut func.blocks else {
        return false;
    };
    if blocks.len() <= 1 {
        return false;
    }
    let mut any_changed = false;

    // Pass A: Forward single-copy join blocks (`si: d_outer = Use(d_inner); goto join;`)
    // where every predecessor of `si` ends with `d_inner = rhs; goto si;` and `d_inner`
    // is unused everywhere outside `si`.
    {
        let bidx: HashMap<u32, usize> = blocks
            .iter()
            .enumerate()
            .map(|(i, b)| (b.id.0, i))
            .collect();
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); blocks.len()];
        for (bi, b) in blocks.iter().enumerate() {
            let mut add = |id: u32| {
                if let Some(&ti) = bidx.get(&id) {
                    preds[ti].push(bi);
                }
            };
            match &b.terminator {
                Some(MirTerminator::Goto(t)) => add(t.0),
                Some(MirTerminator::If {
                    then_block,
                    else_block,
                    ..
                }) => {
                    add(then_block.0);
                    add(else_block.0);
                }
                Some(MirTerminator::Switch {
                    targets, default, ..
                }) => {
                    for (_, t) in targets {
                        add(t.0);
                    }
                    add(default.0);
                }
                Some(MirTerminator::Call { target, unwind, .. }) => {
                    if let Some(t) = target {
                        add(t.0);
                    }
                    if let Some(u) = unwind {
                        add(u.0);
                    }
                }
                Some(MirTerminator::Drop { target, unwind, .. }) => {
                    add(target.0);
                    if let Some(u) = unwind {
                        add(u.0);
                    }
                }
                Some(MirTerminator::Assert { target, .. }) => add(target.0),
                _ => {}
            }
        }

        for si in 1..blocks.len() {
            if blocks[si].label.is_some() || preds[si].is_empty() || blocks[si].stmts.len() != 1 {
                continue;
            }
            let Some(MirTerminator::Goto(join_bb)) = blocks[si].terminator else {
                continue;
            };
            if join_bb == blocks[si].id {
                continue;
            }
            let MirStmtKind::Assign {
                dest: d_outer,
                value: MirRValue::Use(MirValue::Local(d_inner)),
            } = blocks[si].stmts[0].kind
            else {
                continue;
            };
            if d_outer == d_inner
                || func
                    .locals
                    .get(d_inner.0 as usize)
                    .is_none_or(|l| l.is_param)
            {
                continue;
            }
            let si_id = blocks[si].id;
            let all_preds_match = preds[si].iter().all(|&pi| {
                pi != si
                    && blocks[pi].terminator == Some(MirTerminator::Goto(si_id))
                    && matches!(
                        blocks[pi].stmts.last().map(|s| &s.kind),
                        Some(MirStmtKind::Assign { dest, .. }) if *dest == d_inner
                    )
            });
            if !all_preds_match {
                continue;
            }
            let used_outside = collect_local_uses_outside_blocks(blocks, &[si]);
            if used_outside.contains(&d_inner) {
                continue;
            }
            let ps = preds[si].clone();
            for pi in ps {
                if let Some(last_st) = blocks[pi].stmts.last_mut() {
                    if let MirStmtKind::Assign { dest, .. } = &mut last_st.kind {
                        *dest = d_outer;
                    }
                }
                blocks[pi].terminator = Some(MirTerminator::Goto(join_bb));
            }
            any_changed = true;
        }
    }

    // Pass B: Merge `bi -> Goto(succ)` when `in_deg[succ] == 1` and `succ != entry`.
    loop {
        let in_deg = block_in_degrees(blocks);
        let bidx: HashMap<u32, usize> = blocks
            .iter()
            .enumerate()
            .map(|(i, b)| (b.id.0, i))
            .collect();
        let entry_id = blocks[0].id;
        let mut merged_pair: Option<(usize, usize)> = None;
        for (bi, b) in blocks.iter().enumerate() {
            if let Some(MirTerminator::Goto(succ)) = &b.terminator {
                if *succ != b.id && *succ != entry_id && in_deg.get(&succ.0) == Some(&1) {
                    if let Some(&si) = bidx.get(&succ.0) {
                        if si != bi && blocks[si].label.is_none() {
                            merged_pair = Some((bi, si));
                            break;
                        }
                    }
                }
            }
        }
        let Some((bi, si)) = merged_pair else {
            break;
        };
        let succ_stmts = std::mem::take(&mut blocks[si].stmts);
        let succ_term = blocks[si].terminator.take();
        blocks[bi].stmts.extend(succ_stmts);
        blocks[bi].terminator = succ_term;
        any_changed = true;
    }

    any_changed
}

/// Lay out natural loops contiguously (`header ..= latch`, with loop exits emitted AFTER
/// the loop body) and renumber `BlockId`s canonically `0..blocks.len()`.
fn reorder_blocks_loop_contiguous(func: &mut MirFunction) {
    compact_and_renumber_blocks(func);
    let Some(blocks) = func.blocks.take() else {
        return;
    };
    let n = blocks.len();
    if n <= 2 {
        func.blocks = Some(blocks);
        return;
    }

    // Since `compact_and_renumber_blocks` just ran, `blocks[i].id.0 == i as u32`.
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (bi, b) in blocks.iter().enumerate() {
        let mut push_edge = |tid: u32| {
            let ti = tid as usize;
            if ti < n {
                if !succs[bi].contains(&ti) {
                    succs[bi].push(ti);
                }
                if !preds[ti].contains(&bi) {
                    preds[ti].push(bi);
                }
            }
        };
        match &b.terminator {
            Some(MirTerminator::Goto(t)) => push_edge(t.0),
            Some(MirTerminator::If {
                then_block,
                else_block,
                ..
            }) => {
                push_edge(then_block.0);
                push_edge(else_block.0);
            }
            Some(MirTerminator::Switch {
                targets, default, ..
            }) => {
                for (_, t) in targets {
                    push_edge(t.0);
                }
                push_edge(default.0);
            }
            Some(MirTerminator::Call { target, unwind, .. }) => {
                if let Some(t) = target {
                    push_edge(t.0);
                }
                if let Some(u) = unwind {
                    push_edge(u.0);
                }
            }
            Some(MirTerminator::Drop { target, unwind, .. }) => {
                push_edge(target.0);
                if let Some(u) = unwind {
                    push_edge(u.0);
                }
            }
            Some(MirTerminator::Assert { target, .. }) => push_edge(target.0),
            _ => {}
        }
    }

    // Compute exact dominator bitsets (`dom[v]` = set of dominators of `v`).
    let all_nodes: BTreeSet<usize> = (0..n).collect();
    let mut dom: Vec<BTreeSet<usize>> = vec![all_nodes.clone(); n];
    dom[0] = BTreeSet::from([0usize]);
    let mut dom_changed = true;
    while dom_changed {
        dom_changed = false;
        for v in 1..n {
            if preds[v].is_empty() {
                continue;
            }
            let mut inter = dom[preds[v][0]].clone();
            for &p in &preds[v][1..] {
                inter.retain(|x| dom[p].contains(x));
            }
            inter.insert(v);
            if inter != dom[v] {
                dom[v] = inter;
                dom_changed = true;
            }
        }
    }

    // Collect natural loops (`u -> h` where `h` dominates `u`).
    let mut latches_of: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut backedge_set: BTreeSet<(usize, usize)> = BTreeSet::new();
    for u in 0..n {
        for &h in &succs[u] {
            if dom[u].contains(&h) {
                latches_of.entry(h).or_default().insert(u);
                backedge_set.insert((u, h));
            }
        }
    }

    let mut body_of: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for (&h, latches) in &latches_of {
        let mut body = BTreeSet::from([h]);
        let mut q = VecDeque::new();
        for &l in latches {
            if l != h && dom[l].contains(&h) && body.insert(l) {
                q.push_back(l);
            }
        }
        while let Some(u) = q.pop_front() {
            for &p in &preds[u] {
                if dom[p].contains(&h) && body.insert(p) {
                    q.push_back(p);
                }
            }
        }
        // Only treat reducible single-entry natural loops (every node != h has all preds in body).
        let reducible = body
            .iter()
            .all(|&v| v == h || preds[v].iter().all(|p| body.contains(p)));
        if reducible {
            body_of.insert(h, body);
        }
    }

    // Recursive region emitter using collapsed-subloop Reverse Post-Order (RPO):
    // 1. Keeps each natural loop `body_of[h]` contiguous, placing pure latches (`succs[l] == [h]`)
    //    at the end of `body_of[h]` and exits AFTER `body_of[h]`.
    // 2. Within every DAG / loop body region, orders `if/else` and `if/else if/else` diamonds in
    //    exact topological Reverse Post-Order (`B -> Then -> Else -> Join`) so all diamond arms
    //    precede their join block contiguously for branchless C ternary lowering!
    #[allow(clippy::too_many_arguments)]
    fn emit_region(
        seeds: Vec<usize>,
        region: &BTreeSet<usize>,
        deferred_latches: &BTreeSet<usize>,
        succs: &[Vec<usize>],
        backedge_set: &BTreeSet<(usize, usize)>,
        body_of: &BTreeMap<usize, BTreeSet<usize>>,
        latches_of: &BTreeMap<usize, BTreeSet<usize>>,
        active_headers: &mut BTreeSet<usize>,
        visited: &mut [bool],
        order: &mut Vec<usize>,
    ) {
        let eligible_subheaders: Vec<usize> = body_of
            .iter()
            .filter_map(|(&h, b)| {
                if !active_headers.contains(&h)
                    && !visited[h]
                    && !deferred_latches.contains(&h)
                    && b.is_subset(region)
                {
                    Some(h)
                } else {
                    None
                }
            })
            .collect();

        // Select maximal nested sub-loops inside `region` (not strictly contained inside another eligible sub-loop).
        let max_subheaders: BTreeSet<usize> = eligible_subheaders
            .iter()
            .copied()
            .filter(|&h| {
                let bh = &body_of[&h];
                !eligible_subheaders.iter().any(|&h2| {
                    h2 != h && body_of[&h2].len() > bh.len() && body_of[&h2].contains(&h)
                })
            })
            .collect();

        let mut rep_map: HashMap<usize, usize> = HashMap::new();
        for &v in region {
            if !visited[v] && !deferred_latches.contains(&v) {
                rep_map.insert(v, v);
            }
        }
        for &mh in &max_subheaders {
            for &v in &body_of[&mh] {
                if rep_map.contains_key(&v) {
                    rep_map.insert(v, mh);
                }
            }
        }

        let out_reps = |r: usize| -> Vec<usize> {
            let mut outs: Vec<usize> = Vec::new();
            if max_subheaders.contains(&r) {
                let sub_b = &body_of[&r];
                // Prioritize loop header's own exit edge first, then any other loop exits.
                for &s in &succs[r] {
                    if !sub_b.contains(&s) {
                        if let Some(&sr) = rep_map.get(&s) {
                            if sr != r && !outs.contains(&sr) {
                                outs.push(sr);
                            }
                        }
                    }
                }
                for &v in sub_b {
                    for &s in &succs[v] {
                        if !sub_b.contains(&s) {
                            if let Some(&sr) = rep_map.get(&s) {
                                if sr != r && !outs.contains(&sr) {
                                    outs.push(sr);
                                }
                            }
                        }
                    }
                }
            } else {
                for &s in &succs[r] {
                    if backedge_set.contains(&(r, s)) {
                        continue;
                    }
                    if let Some(&sr) = rep_map.get(&s) {
                        if sr != r && !outs.contains(&sr) {
                            outs.push(sr);
                        }
                    }
                }
            }
            outs
        };

        fn dfs_postorder(
            r: usize,
            out_reps: &dyn Fn(usize) -> Vec<usize>,
            seen: &mut HashSet<usize>,
            post: &mut Vec<usize>,
        ) {
            if !seen.insert(r) {
                return;
            }
            let succ_list = out_reps(r);
            // Explore `else` before `then` in postorder so `reverse()` yields `[B, then, else, join]`.
            for &nx in succ_list.iter().rev() {
                dfs_postorder(nx, out_reps, seen, post);
            }
            post.push(r);
        }

        let mut seen_reps: HashSet<usize> = HashSet::new();
        let mut post_reps: Vec<usize> = Vec::new();
        let mut seed_reps: Vec<usize> = Vec::new();
        for s in seeds {
            if let Some(&sr) = rep_map.get(&s) {
                if !seed_reps.contains(&sr) {
                    seed_reps.push(sr);
                }
            }
        }
        for &sr in seed_reps.iter().rev() {
            dfs_postorder(sr, &out_reps, &mut seen_reps, &mut post_reps);
        }
        post_reps.reverse();

        for r in post_reps {
            if visited[r] {
                continue;
            }
            if max_subheaders.contains(&r) {
                let sub_body = &body_of[&r];
                active_headers.insert(r);
                visited[r] = true;
                order.push(r);

                let sub_latches: BTreeSet<usize> = latches_of
                    .get(&r)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|&l| {
                        l != r
                            && !body_of.contains_key(&l)
                            && succs[l]
                                .iter()
                                .filter(|&&s| sub_body.contains(&s))
                                .all(|&s| s == r)
                    })
                    .collect();

                let in_seeds: Vec<usize> = succs[r]
                    .iter()
                    .copied()
                    .filter(|s| sub_body.contains(s))
                    .collect();
                emit_region(
                    in_seeds,
                    sub_body,
                    &sub_latches,
                    succs,
                    backedge_set,
                    body_of,
                    latches_of,
                    active_headers,
                    visited,
                    order,
                );

                let empty_def = BTreeSet::new();
                let mut latch_seeds: Vec<usize> = sub_latches.into_iter().collect();
                for &rem in sub_body {
                    if !visited[rem] && !latch_seeds.contains(&rem) {
                        latch_seeds.push(rem);
                    }
                }
                emit_region(
                    latch_seeds,
                    sub_body,
                    &empty_def,
                    succs,
                    backedge_set,
                    body_of,
                    latches_of,
                    active_headers,
                    visited,
                    order,
                );
            } else {
                visited[r] = true;
                order.push(r);
            }
        }
    }

    let mut visited = vec![false; n];
    let mut active_headers = BTreeSet::new();
    let empty_def = BTreeSet::new();
    let mut order = Vec::with_capacity(n);
    emit_region(
        vec![0usize],
        &all_nodes,
        &empty_def,
        &succs,
        &backedge_set,
        &body_of,
        &latches_of,
        &mut active_headers,
        &mut visited,
        &mut order,
    );
    for i in 0..n {
        if !visited[i] {
            order.push(i);
        }
    }
    debug_assert_eq!(order.len(), n);
    debug_assert_eq!(order[0], 0);

    if order.iter().enumerate().all(|(i, &o)| i == o) {
        func.blocks = Some(blocks);
        return;
    }

    let mut old_opt: Vec<Option<MirBlock>> = blocks.into_iter().map(Some).collect();
    let mut reordered: Vec<MirBlock> = Vec::with_capacity(n);
    let mut id_map: HashMap<u32, BlockId> = HashMap::with_capacity(n);
    for (new_idx, old_idx) in order.into_iter().enumerate() {
        let b = old_opt[old_idx].take().unwrap();
        id_map.insert(b.id.0, BlockId(new_idx as u32));
        reordered.push(b);
    }
    let map_bb = |b: &BlockId| -> BlockId { id_map.get(&b.0).copied().unwrap_or(*b) };
    for b in &mut reordered {
        b.id = map_bb(&b.id);
        if let Some(term) = &mut b.terminator {
            match term {
                MirTerminator::Goto(t) => *t = map_bb(t),
                MirTerminator::If {
                    then_block,
                    else_block,
                    ..
                } => {
                    *then_block = map_bb(then_block);
                    *else_block = map_bb(else_block);
                }
                MirTerminator::Switch {
                    targets, default, ..
                } => {
                    for (_, t) in targets {
                        *t = map_bb(t);
                    }
                    *default = map_bb(default);
                }
                MirTerminator::Call { target, unwind, .. } => {
                    if let Some(t) = target {
                        *t = map_bb(t);
                    }
                    if let Some(u) = unwind {
                        *u = map_bb(u);
                    }
                }
                MirTerminator::Drop { target, unwind, .. } => {
                    *target = map_bb(target);
                    if let Some(u) = unwind {
                        *u = map_bb(u);
                    }
                }
                MirTerminator::Assert { target, .. } => *target = map_bb(target),
                _ => {}
            }
        }
    }
    func.blocks = Some(reordered);
}

fn block_in_degrees(blocks: &[MirBlock]) -> HashMap<u32, usize> {
    let mut deg: HashMap<u32, usize> = HashMap::new();
    if let Some(first) = blocks.first() {
        deg.insert(first.id.0, 1);
    }
    for b in blocks {
        let mut inc = |id: u32| {
            *deg.entry(id).or_insert(0) += 1;
        };
        match &b.terminator {
            Some(MirTerminator::Goto(t)) => inc(t.0),
            Some(MirTerminator::If {
                then_block,
                else_block,
                ..
            }) => {
                inc(then_block.0);
                inc(else_block.0);
            }
            Some(MirTerminator::Switch {
                targets, default, ..
            }) => {
                for (_, t) in targets {
                    inc(t.0);
                }
                inc(default.0);
            }
            Some(MirTerminator::Call { target, unwind, .. }) => {
                if let Some(t) = target {
                    inc(t.0);
                }
                if let Some(u) = unwind {
                    inc(u.0);
                }
            }
            Some(MirTerminator::Drop { target, unwind, .. }) => {
                inc(target.0);
                if let Some(u) = unwind {
                    inc(u.0);
                }
            }
            Some(MirTerminator::Assert { target, .. }) => inc(target.0),
            _ => {}
        }
    }
    deg
}

fn is_pure_non_trapping_bool_rhs_rvalue(rv: &MirRValue) -> bool {
    match rv {
        MirRValue::Use(_) | MirRValue::Cast { .. } => true,
        MirRValue::UnaryOp {
            op: UnaryOp::Not | UnaryOp::BitNot,
            ..
        } => true,
        MirRValue::BinaryOp { op, .. } => matches!(
            op,
            BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor
        ),
        _ => false,
    }
}

fn collect_local_uses_outside_blocks(blocks: &[MirBlock], excluded: &[usize]) -> HashSet<LocalId> {
    let mut used = HashSet::new();
    fn mark_val(used: &mut HashSet<LocalId>, v: &MirValue) {
        if let MirValue::Local(id) = v {
            used.insert(*id);
        }
    }
    for (bi, b) in blocks.iter().enumerate() {
        if excluded.contains(&bi) {
            continue;
        }
        for st in &b.stmts {
            match &st.kind {
                MirStmtKind::Assign { value, .. }
                | MirStmtKind::DerefAssign { value, .. }
                | MirStmtKind::FieldDerefAssign { value, .. }
                | MirStmtKind::FieldAssign { value, .. }
                | MirStmtKind::GlobalStore { value, .. } => match value {
                    MirRValue::Use(v) | MirRValue::Repeat { value: v, .. } => {
                        mark_val(&mut used, v)
                    }
                    MirRValue::BinaryOp { left, right, .. } => {
                        mark_val(&mut used, left);
                        mark_val(&mut used, right);
                    }
                    MirRValue::UnaryOp { operand, .. } | MirRValue::Cast { value: operand, .. } => {
                        mark_val(&mut used, operand);
                    }
                    MirRValue::Ref { place, .. }
                    | MirRValue::AddressOf { place, .. }
                    | MirRValue::Discriminant(place)
                    | MirRValue::Len(place) => {
                        used.insert(place.local);
                        for p in &place.projections {
                            if let PlaceProjection::Index(ix) = p {
                                used.insert(*ix);
                            }
                        }
                    }
                    MirRValue::Aggregate { operands, .. } => {
                        for o in operands {
                            mark_val(&mut used, o);
                        }
                    }
                    MirRValue::FieldAccess { base, .. } | MirRValue::VariantField { base, .. } => {
                        mark_val(&mut used, base)
                    }
                    MirRValue::IndexAccess { base, index, .. } => {
                        mark_val(&mut used, base);
                        mark_val(&mut used, index);
                    }
                    MirRValue::Deref { ptr, .. } => mark_val(&mut used, ptr),
                    MirRValue::TextureSample {
                        texture,
                        sampler,
                        coords,
                    } => {
                        mark_val(&mut used, texture);
                        mark_val(&mut used, sampler);
                        mark_val(&mut used, coords);
                    }
                    _ => {}
                },
                MirStmtKind::IndexStore {
                    base, index, value, ..
                } => {
                    mark_val(&mut used, base);
                    mark_val(&mut used, index);
                    if let MirRValue::Use(v) = value {
                        mark_val(&mut used, v);
                    }
                }
                _ => {}
            }
            if let MirStmtKind::DerefAssign { ptr, .. }
            | MirStmtKind::FieldDerefAssign { ptr, .. } = &st.kind
            {
                used.insert(*ptr);
            }
            if let MirStmtKind::FieldAssign { base, .. } = &st.kind {
                used.insert(*base);
            }
        }
        match &b.terminator {
            Some(MirTerminator::If { cond, .. }) => mark_val(&mut used, cond),
            Some(MirTerminator::Switch { value, .. }) => mark_val(&mut used, value),
            Some(MirTerminator::Return(Some(v))) => mark_val(&mut used, v),
            Some(MirTerminator::Call { func: cf, args, .. }) => {
                mark_val(&mut used, cf);
                for a in args {
                    mark_val(&mut used, a);
                }
            }
            Some(MirTerminator::Assert { cond, .. }) => mark_val(&mut used, cond),
            Some(MirTerminator::Drop { place, .. }) => {
                used.insert(place.local);
            }
            _ => {}
        }
    }
    used
}

/// Fold pure side-effect-free short-circuit boolean diamonds (`c1 || c2` -> `c1 | c2`, `c1 && c2` -> `c1 & c2`).
fn fold_pure_bool_short_circuits(func: &mut MirFunction) -> bool {
    let Some(mut blocks) = func.blocks.take() else {
        return false;
    };
    let bidx: HashMap<u32, usize> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id.0, i))
        .collect();
    let in_deg = block_in_degrees(&blocks);
    let mut changed = false;

    for bi in 0..blocks.len() {
        let Some(MirTerminator::If {
            cond: MirValue::Local(c1),
            then_block,
            else_block,
        }) = blocks[bi].terminator.clone()
        else {
            continue;
        };
        let Some(&ti) = bidx.get(&then_block.0) else {
            continue;
        };
        let Some(&ei) = bidx.get(&else_block.0) else {
            continue;
        };
        if ti == bi || ei == bi || ti == ei {
            continue;
        }
        if in_deg.get(&then_block.0) != Some(&1) || in_deg.get(&else_block.0) != Some(&1) {
            continue;
        }
        let (Some(MirTerminator::Goto(tj)), Some(MirTerminator::Goto(ej))) =
            (&blocks[ti].terminator, &blocks[ei].terminator)
        else {
            continue;
        };
        if tj != ej {
            continue;
        }
        let join_bb = *tj;

        // Check `||`: `then_block` sets `res = true`, `else_block` computes pure `res = rhs`.
        // Or `&&`: `else_block` sets `res = false`, `then_block` computes pure `res = rhs`.
        let check_short = |short_bi: usize, expected_bool: bool| -> Option<LocalId> {
            let b = &blocks[short_bi];
            if b.stmts.len() != 1 {
                return None;
            }
            if let MirStmtKind::Assign {
                dest,
                value: MirRValue::Use(MirValue::Const(MirConst::Bool(bv))),
            } = &b.stmts[0].kind
            {
                if *bv == expected_bool
                    && matches!(
                        func.locals.get(dest.0 as usize).map(|l| &l.ty),
                        Some(MirType::Bool)
                    )
                {
                    return Some(*dest);
                }
            }
            None
        };

        let mode: Option<(BinOp, LocalId, usize, usize)> =
            if let Some(res_id) = check_short(ti, true) {
                Some((BinOp::BitOr, res_id, ti, ei))
            } else if let Some(res_id) = check_short(ei, false) {
                Some((BinOp::BitAnd, res_id, ei, ti))
            } else {
                None
            };
        let Some((comb_op, res_id, short_bi, rhs_bi)) = mode else {
            continue;
        };

        // Keep short-circuiting for 3+-way `||` chains (e.g. bounding-hull fast-reject tests
        // where the first predicate rejects most iterations and folding into bitwise `|` hurts
        // branch prediction and register pressure).
        if comb_op == BinOp::BitOr {
            let c1_is_bitor = blocks[bi].stmts.iter().rev().find_map(|st| match &st.kind {
                MirStmtKind::Assign { dest, value } if *dest == c1 => Some(matches!(
                    value,
                    MirRValue::BinaryOp {
                        op: BinOp::BitOr,
                        ..
                    }
                )),
                _ => None,
            }) == Some(true);
            let chains_into_or = bidx.get(&join_bb.0).is_some_and(|&jbi| {
                blocks[jbi].stmts.is_empty()
                    && matches!(
                        &blocks[jbi].terminator,
                        Some(MirTerminator::If {
                            cond: MirValue::Local(jc),
                            then_block: jtb,
                            ..
                        }) if *jc == res_id
                            && bidx
                                .get(&jtb.0)
                                .is_some_and(|&jti| check_short(jti, true).is_some())
                    )
            });
            if c1_is_bitor || chains_into_or {
                continue;
            }
        }

        let rhs_blk = &blocks[rhs_bi];
        if rhs_blk.stmts.is_empty() || rhs_blk.stmts.len() > 2 {
            continue;
        }
        let used_outside = collect_local_uses_outside_blocks(&blocks, &[short_bi, rhs_bi]);
        let mut rhs_ok = true;
        let mut rhs_final_val: Option<MirValue> = None;
        let mut hoisted_stmts: Vec<MirStmt> = Vec::new();
        for (si, st) in rhs_blk.stmts.iter().enumerate() {
            let MirStmtKind::Assign { dest, value } = &st.kind else {
                rhs_ok = false;
                break;
            };
            if !is_pure_non_trapping_bool_rhs_rvalue(value) {
                rhs_ok = false;
                break;
            }
            if si + 1 == rhs_blk.stmts.len() {
                if *dest != res_id {
                    rhs_ok = false;
                    break;
                }
                match value {
                    MirRValue::Use(v) => {
                        rhs_final_val = Some(v.clone());
                    }
                    _ => {
                        // Materialize into a fresh Bool temporary so `res_id = c1 &/| tmp`.
                        let tmp_id = LocalId(func.locals.len() as u32);
                        func.locals.push(MirLocal::new(tmp_id, MirType::Bool));
                        hoisted_stmts.push(MirStmt::assign(tmp_id, value.clone()));
                        rhs_final_val = Some(MirValue::Local(tmp_id));
                    }
                }
            } else {
                if *dest == res_id || *dest == c1 || used_outside.contains(dest) {
                    rhs_ok = false;
                    break;
                }
                hoisted_stmts.push(st.clone());
            }
        }
        let Some(c2_val) = rhs_final_val.filter(|_| rhs_ok) else {
            continue;
        };

        blocks[bi].stmts.extend(hoisted_stmts);
        blocks[bi].stmts.push(MirStmt::assign(
            res_id,
            MirRValue::BinaryOp {
                op: comb_op,
                left: MirValue::Local(c1),
                right: c2_val,
            },
        ));
        blocks[bi].terminator = Some(MirTerminator::Goto(join_bb));
        changed = true;
        break;
    }

    func.blocks = Some(blocks);
    changed
}

/// Lower `>= 4`-arm `if (disc == C_0) ... else if (disc == C_1) ...` chains into `MirTerminator::Switch`.
fn lower_eq_chains_to_switch(func: &mut MirFunction) -> bool {
    let Some(mut blocks) = func.blocks.take() else {
        return false;
    };
    let bidx: HashMap<u32, usize> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id.0, i))
        .collect();
    let in_deg = block_in_degrees(&blocks);

    // Helper: inspect the last statement + `If` terminator of block `bi` for `cond = (disc == C)`.
    let match_eq_test = |bi: usize,
                         blocks_ref: &[MirBlock]|
     -> Option<(LocalId, MirConst, BlockId, BlockId, LocalId)> {
        let b = &blocks_ref[bi];
        let Some(MirTerminator::If {
            cond: MirValue::Local(cond_id),
            then_block,
            else_block,
        }) = &b.terminator
        else {
            return None;
        };
        let last = b.stmts.last()?;
        let MirStmtKind::Assign {
            dest,
            value:
                MirRValue::BinaryOp {
                    op: BinOp::Eq,
                    left,
                    right,
                },
        } = &last.kind
        else {
            return None;
        };
        if dest != cond_id {
            return None;
        }
        match (left, right) {
            (MirValue::Local(d), MirValue::Const(c @ (MirConst::Int(..) | MirConst::Uint(..))))
            | (MirValue::Const(c @ (MirConst::Int(..) | MirConst::Uint(..))), MirValue::Local(d)) => {
                Some((*d, c.clone(), *then_block, *else_block, *cond_id))
            }
            _ => None,
        }
    };

    let mut changed = false;
    for head_bi in 0..blocks.len() {
        let Some((disc, c0, arm0, mut next_else, head_cond)) = match_eq_test(head_bi, &blocks)
        else {
            continue;
        };
        if !matches!(
            func.locals.get(disc.0 as usize).map(|l| &l.ty),
            Some(MirType::Int(..))
        ) {
            continue;
        }

        let mut cases: Vec<(MirConst, BlockId)> = vec![(c0.clone(), arm0)];
        let mut seen_vals: HashSet<i128> = HashSet::new();
        let const_i128 = |c: &MirConst| -> Option<i128> {
            match c {
                MirConst::Int(v, _) => Some(*v),
                MirConst::Uint(v, _) => i128::try_from(*v).ok(),
                _ => None,
            }
        };
        let Some(v0) = const_i128(&c0) else {
            continue;
        };
        seen_vals.insert(v0);

        let mut chain_bis: Vec<usize> = Vec::new();
        while let Some(&nbi) = bidx.get(&next_else.0) {
            if nbi == head_bi || chain_bis.contains(&nbi) || in_deg.get(&next_else.0) != Some(&1) {
                break;
            }
            // Intermediate test block must have ONLY the single `cond = (disc == C)` statement!
            if blocks[nbi].stmts.len() != 1 {
                break;
            }
            let Some((ndisc, nc, narm, nelse, _)) = match_eq_test(nbi, &blocks) else {
                break;
            };
            if ndisc != disc {
                break;
            }
            let Some(nv) = const_i128(&nc) else {
                break;
            };
            chain_bis.push(nbi);
            if seen_vals.insert(nv) {
                cases.push((nc, narm));
            }
            next_else = nelse;
        }

        if cases.len() >= 4 {
            let mut excl = chain_bis.clone();
            excl.push(head_bi);
            let used_outside = collect_local_uses_outside_blocks(&blocks, &excl);
            if !used_outside.contains(&head_cond) {
                blocks[head_bi].stmts.pop();
            }
            blocks[head_bi].terminator = Some(MirTerminator::Switch {
                value: MirValue::Local(disc),
                targets: cases,
                default: next_else,
            });
            changed = true;
            break;
        }
    }

    func.blocks = Some(blocks);
    changed
}

fn compute_function_attributes(module: &MirModule, info: &mut ModuleOpt3Info) {
    // Collect address-taken functions so we never mark fn-pointer targets `always_inline`.
    let mut addr_taken: HashSet<String> = HashSet::new();
    for f in &module.functions {
        for b in f.blocks.iter().flatten() {
            for st in &b.stmts {
                let check_rv = |rv: &MirRValue, set: &mut HashSet<String>| match rv {
                    MirRValue::Use(MirValue::Function(n) | MirValue::Global(n)) => {
                        set.insert(n.to_string());
                    }
                    MirRValue::Aggregate { operands, .. } => {
                        for o in operands {
                            if let MirValue::Function(n) | MirValue::Global(n) = o {
                                set.insert(n.to_string());
                            }
                        }
                    }
                    _ => {}
                };
                match &st.kind {
                    MirStmtKind::Assign { value, .. }
                    | MirStmtKind::DerefAssign { value, .. }
                    | MirStmtKind::FieldDerefAssign { value, .. }
                    | MirStmtKind::FieldAssign { value, .. }
                    | MirStmtKind::IndexStore { value, .. }
                    | MirStmtKind::GlobalStore { value, .. } => check_rv(value, &mut addr_taken),
                    _ => {}
                }
            }
            if let Some(MirTerminator::Call { args, .. }) = &b.terminator {
                for a in args {
                    if let MirValue::Function(n) | MirValue::Global(n) = a {
                        addr_taken.insert(n.to_string());
                    }
                }
            }
        }
    }

    // Build call graph to detect recursive SCCs.
    let mut calls_map: HashMap<String, HashSet<String>> = HashMap::new();
    for f in &module.functions {
        let Some(blocks) = &f.blocks else {
            continue;
        };
        let mut cs = HashSet::new();
        for b in blocks {
            if let Some(MirTerminator::Call { func: callee, .. }) = &b.terminator {
                if let Some(cn) = CBackend::callee_name(callee) {
                    cs.insert(cn.to_string());
                }
            }
        }
        calls_map.insert(f.name.to_string(), cs);
    }
    let is_recursive = |start: &str| -> bool {
        let mut seen = HashSet::new();
        let mut q = VecDeque::new();
        if let Some(direct) = calls_map.get(start) {
            for c in direct {
                if seen.insert(c.clone()) {
                    q.push_back(c.clone());
                }
            }
        }
        while let Some(u) = q.pop_front() {
            if u == start {
                return true;
            }
            if let Some(nxts) = calls_map.get(&u) {
                for v in nxts {
                    if seen.insert(v.clone()) {
                        q.push_back(v.clone());
                    }
                }
            }
        }
        false
    };

    for f in &module.functions {
        let Some(blocks) = &f.blocks else {
            continue;
        };
        let fname = f.name.as_ref();
        let has_loops = !compute_backedges_simple(blocks).is_empty();
        if has_loops && f.shader_stage.is_none() && module.functions.len() <= 32 {
            info.hot_fns.insert(fname.to_string());
        }
        let has_large_stack_array = f
            .locals
            .iter()
            .any(|l| matches!(l.ty, MirType::Array(_, n) if n >= 32));
        let max_inline_blocks = if module.functions.len() > 32 { 1 } else { 72 };
        if f.linkage == Linkage::Internal
            && !f.is_c_export
            && f.shader_stage.is_none()
            && !f.sig.is_variadic
            && fname != "main"
            && !addr_taken.contains(fname)
            && !has_large_stack_array
            && blocks.len() <= max_inline_blocks
            && !is_recursive(fname)
        {
            info.always_inline_fns.insert(fname.to_string());
        }
    }

    for fn_name in info.swar_popcnt31_fns.keys() {
        info.always_inline_fns.insert(fn_name.clone());
        info.const_fns.insert(fn_name.clone());
    }

    // Fixed-point `const` and `pure` inference for non-void internal functions that cannot trap/exit.
    // Note: in GCC, `__attribute__((const))` / `__attribute__((pure))` must ONLY be placed on
    // functions that always return normally without `exit()` traps (otherwise GCC DCE could drop
    // a side-effecting bounds/div trap if the return value were unused!).
    // Wait: we only mark functions `const`/`pure` when EVERY statement/call in `f` is non-trapping
    // (or `swar_popcnt31_fns`) AND `f` terminates (`!has_loops`)!
    for _pass in 0..3 {
        for f in &module.functions {
            let fname = f.name.as_ref();
            if info.const_fns.contains(fname)
                || info.pure_fns.contains(fname)
                || f.linkage != Linkage::Internal
                || f.is_c_export
                || f.shader_stage.is_some()
                || fname == "main"
                || matches!(f.sig.ret, MirType::Void)
            {
                continue;
            }
            let Some(blocks) = &f.blocks else {
                continue;
            };
            if blocks.is_empty() || !compute_backedges_simple(blocks).is_empty() {
                continue;
            }
            let scalar_only_params = f
                .locals
                .iter()
                .filter(|l| l.is_param)
                .all(|l| matches!(l.ty, MirType::Int(..) | MirType::Float(..) | MirType::Bool));
            let mut reads_mem_or_global = false;
            let mut ok = true;
            for b in blocks {
                for st in &b.stmts {
                    match &st.kind {
                        MirStmtKind::Assign { value, .. } => match value {
                            MirRValue::Use(MirValue::Global(_))
                            | MirRValue::AddressOfGlobal { .. } => {
                                reads_mem_or_global = true;
                            }
                            MirRValue::Deref { .. } => {
                                reads_mem_or_global = true;
                            }
                            MirRValue::IndexAccess { .. } => {
                                ok = false;
                                break;
                            }
                            MirRValue::BinaryOp { op, .. }
                                if matches!(
                                    op,
                                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
                                ) =>
                            {
                                // Checked integer arithmetic may call exit(101) unless proven safe;
                                // skip `const`/`pure` when unchecked traps remain.
                                ok = false;
                                break;
                            }
                            MirRValue::UnaryOp {
                                op: UnaryOp::Neg, ..
                            } => {
                                ok = false;
                                break;
                            }
                            _ => {}
                        },
                        MirStmtKind::StorageLive(_)
                        | MirStmtKind::StorageDead(_)
                        | MirStmtKind::Nop => {}
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    break;
                }
                match &b.terminator {
                    Some(MirTerminator::Call { func: callee, .. }) => {
                        let Some(cn) = CBackend::callee_name(callee) else {
                            ok = false;
                            break;
                        };
                        if info.const_fns.contains(cn) || is_pure_math_call(cn) {
                            // still const-eligible
                        } else if info.pure_fns.contains(cn) || cn == "build_hvec_len" {
                            reads_mem_or_global = true;
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    Some(MirTerminator::Assert { .. }) | Some(MirTerminator::Drop { .. }) => {
                        ok = false;
                        break;
                    }
                    _ => {}
                }
            }
            if ok {
                if scalar_only_params && !reads_mem_or_global {
                    info.const_fns.insert(fname.to_string());
                } else {
                    info.pure_fns.insert(fname.to_string());
                }
            }
        }
    }
}

/// Identify contiguous reducible natural loops `blocks[hdr_idx ..= back_idx]` and prove
/// `#pragma GCC ivdep` / `#pragma GCC unroll` when iteration-independent.
#[allow(clippy::too_many_arguments)]
pub(super) fn plan_structured_loops(
    func: &MirFunction,
    hoist: Option<&VecHoist>,
    swar_fns: &BTreeMap<String, LocalId>,
    has_block_frees: bool,
    const_params: &HashMap<LocalId, i128>,
    safe_ops: &HashMap<(u32, usize), SafeOp>,
    safe_vec_stmts: &HashSet<(u32, usize)>,
    safe_vec_calls: &HashSet<u32>,
) -> FnLoopPlan {
    let mut plan = FnLoopPlan::default();
    if has_block_frees {
        return plan;
    }
    let Some(blocks) = &func.blocks else {
        return plan;
    };
    let n = blocks.len();
    if n < 2 {
        return plan;
    }
    let bidx: HashMap<u32, usize> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id.0, i))
        .collect();
    let backedges = compute_backedges_simple(blocks);
    if backedges.is_empty() {
        return plan;
    }

    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (bi, b) in blocks.iter().enumerate() {
        let mut add = |id: u32| {
            if let Some(&ti) = bidx.get(&id) {
                preds[ti].push(bi);
            }
        };
        match &b.terminator {
            Some(MirTerminator::Goto(t)) => add(t.0),
            Some(MirTerminator::If {
                then_block,
                else_block,
                ..
            }) => {
                add(then_block.0);
                add(else_block.0);
            }
            Some(MirTerminator::Call {
                target: Some(t), ..
            }) => add(t.0),
            Some(MirTerminator::Switch {
                targets, default, ..
            }) => {
                for (_, t) in targets {
                    add(t.0);
                }
                add(default.0);
            }
            Some(MirTerminator::Drop { target, .. })
            | Some(MirTerminator::Assert { target, .. }) => add(target.0),
            _ => {}
        }
    }

    let mut header_backs: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &(src, hdr) in &backedges {
        header_backs.entry(hdr).or_default().push(src);
    }

    // Simple single-assign constant map for loop limits / row strides.
    let mut single_rhs: HashMap<LocalId, Option<&MirRValue>> = HashMap::new();
    for b in blocks {
        for st in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                match single_rhs.get_mut(dest) {
                    None => {
                        single_rhs.insert(*dest, Some(value));
                    }
                    Some(slot) => *slot = None,
                }
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
            single_rhs.insert(*d, None);
        }
    }
    let mut single_const: HashMap<LocalId, Option<i128>> = HashMap::new();
    for (&pid, &pval) in const_params {
        single_const.insert(pid, Some(pval));
    }
    for _ in 0..3 {
        let ev = |v: &MirValue, m: &HashMap<LocalId, Option<i128>>| -> Option<i128> {
            match v {
                MirValue::Const(MirConst::Int(c, _)) => Some(*c),
                MirValue::Local(id) => m.get(id).copied().flatten(),
                _ => None,
            }
        };
        for (&d, r_opt) in &single_rhs {
            if single_const.get(&d).copied().flatten().is_some() {
                continue;
            }
            let Some(rhs) = r_opt else {
                single_const.insert(d, None);
                continue;
            };
            let cv = match rhs {
                MirRValue::Use(v) => ev(v, &single_const),
                MirRValue::BinaryOp { op, left, right } => {
                    if let (Some(l), Some(r)) = (ev(left, &single_const), ev(right, &single_const))
                    {
                        match op {
                            BinOp::Add => l.checked_add(r),
                            BinOp::Sub => l.checked_sub(r),
                            BinOp::Mul => l.checked_mul(r),
                            _ => None,
                        }
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if cv.is_some() {
                single_const.insert(d, cv);
            }
        }
    }

    for (&hdr, srcs) in &header_backs {
        if srcs.len() != 1 {
            continue;
        }
        let back_idx = srcs[0];
        if back_idx <= hdr {
            continue;
        }
        let Some(MirTerminator::Goto(back_target)) = &blocks[back_idx].terminator else {
            continue;
        };
        if back_target.0 != blocks[hdr].id.0 {
            continue;
        }
        let Some(MirTerminator::If {
            cond,
            then_block,
            else_block,
        }) = &blocks[hdr].terminator
        else {
            continue;
        };
        if bidx.get(&then_block.0) != Some(&(hdr + 1)) {
            continue;
        }
        let Some(&else_idx) = bidx.get(&else_block.0) else {
            continue;
        };
        if (hdr..=back_idx).contains(&else_idx) {
            continue;
        }

        // Compute natural loop body and verify it equals `hdr ..= back_idx` with no external entries
        // into `hdr + 1 ..= back_idx` and no internal jumps to `hdr` other than `back_idx`.
        let mut nat_body: HashSet<usize> = HashSet::new();
        nat_body.insert(hdr);
        nat_body.insert(back_idx);
        let mut stack = vec![back_idx];
        while let Some(u) = stack.pop() {
            for &p in &preds[u] {
                if nat_body.insert(p) {
                    stack.push(p);
                }
            }
        }
        if nat_body.len() != (back_idx - hdr + 1)
            || !(hdr..=back_idx).all(|bi| nat_body.contains(&bi))
        {
            continue;
        }
        let external_mid_entry =
            (hdr + 1..=back_idx).any(|bi| preds[bi].iter().any(|p| !(hdr..=back_idx).contains(p)));
        let extra_hdr_jump = (hdr..back_idx).any(|bi| preds[hdr].contains(&bi));
        if external_mid_entry || extra_hdr_jump {
            continue;
        }

        plan.by_hdr.insert(
            hdr,
            StructuredLoop {
                hdr_idx: hdr,
                back_idx,
                cond: cond.clone(),
                then_block: *then_block,
                else_block: *else_block,
                ivdep: false,
                unroll: None,
                for_loop: None,
                unroll_jam: None,
                version: None,
            },
        );
    }

    // Filter out any non-nested overlapping intervals (defensive).
    let hdrs: Vec<usize> = plan.by_hdr.keys().copied().collect();
    let mut bad_hdrs = HashSet::new();
    for &h1 in &hdrs {
        let b1 = plan.by_hdr[&h1].back_idx;
        for &h2 in &hdrs {
            if h1 < h2 {
                let b2 = plan.by_hdr[&h2].back_idx;
                if h2 <= b1 && b1 < b2 {
                    bad_hdrs.insert(h2);
                }
            }
        }
    }
    for bh in bad_hdrs {
        plan.by_hdr.remove(&bh);
    }

    // Prove `ivdep` and `unroll` on innermost loops, and geometric unrolling on outer power-of-2 stage loops.
    let mut valid_hdrs: Vec<usize> = plan.by_hdr.keys().copied().collect();
    for &hdr in &valid_hdrs {
        let back_idx = plan.by_hdr[&hdr].back_idx;
        let is_innermost = valid_hdrs
            .iter()
            .all(|&oh| oh == hdr || !(hdr..=back_idx).contains(&oh));
        if is_innermost {
            let (ivdep, unroll) = prove_innermost_loop_simd(
                func,
                blocks,
                hdr,
                back_idx,
                hoist,
                swar_fns,
                &single_const,
            );
            if let Some(sl) = plan.by_hdr.get_mut(&hdr) {
                sl.ivdep = ivdep;
                sl.unroll = unroll;
            }
        } else if let Some(g_unroll) =
            detect_geometric_stage_loop_unroll(blocks, hdr, back_idx, &single_const)
        {
            if let Some(sl) = plan.by_hdr.get_mut(&hdr) {
                sl.unroll = Some(g_unroll);
            }
        }
    }

    // Sort innermost loops first (descending `hdr_idx`) and sink Mersenne bitmasks (`& ((1<<k)-1)`)
    // out of serial LCG / FNV-1a recurrences to single-predecessor loop exits.
    valid_hdrs.sort_by(|a, b| b.cmp(a));
    prove_mersenne_loop_sinks(
        func,
        blocks,
        &preds,
        &bidx,
        &valid_hdrs,
        &single_const,
        safe_ops,
        &mut plan,
    );

    for (&hdr, sl) in &plan.by_hdr {
        plan.closing_at.entry(sl.back_idx).or_default().push(hdr);
    }
    for vec_hdrs in plan.closing_at.values_mut() {
        // Close innermost loops first (largest `hdr_idx` first).
        vec_hdrs.sort_by(|a, b| b.cmp(a));
    }

    // Detect canonical C `for (; iv < limit; iv += step)` loops, bit-exact 4x outer-loop
    // unroll-and-jam on `restrict` FMA nests, and sound fail-closed loop bounds versioning.
    let all_hdrs: Vec<usize> = plan.by_hdr.keys().copied().collect();
    for &hdr in &all_hdrs {
        let back_idx = plan.by_hdr[&hdr].back_idx;
        if plan.closing_at.get(&back_idx).map_or(0, |v| v.len()) == 1 {
            if let Some(cf) =
                detect_canonical_for_loop(func, blocks, hdr, back_idx, &single_const, safe_ops)
            {
                if let Some(sl) = plan.by_hdr.get_mut(&hdr) {
                    sl.for_loop = Some(cf);
                }
            }
        }
    }

    // Detect bit-exact 4x unroll-and-jam on outer `for` loops wrapping a single inner `for` FMA loop.
    let mut uj_inner_hdrs: HashSet<usize> = HashSet::new();
    for &hdr in &all_hdrs {
        if let Some(uj) = detect_unroll_jam_fma4(
            func,
            blocks,
            hdr,
            &plan,
            hoist,
            safe_vec_stmts,
            safe_vec_calls,
            safe_ops,
        ) {
            let inner_hdr = hdr + 2;
            uj_inner_hdrs.insert(inner_hdr);
            if let Some(sl) = plan.by_hdr.get_mut(&hdr) {
                sl.unroll_jam = Some(uj);
            }
        }
    }

    // Detect sound fail-closed loop bounds versioning on branchless innermost loops with dynamic `bl_vat`.
    for &hdr in &all_hdrs {
        if uj_inner_hdrs.contains(&hdr) {
            continue;
        }
        let back_idx = plan.by_hdr[&hdr].back_idx;
        let is_innermost = all_hdrs
            .iter()
            .all(|&oh| oh == hdr || !(hdr..=back_idx).contains(&oh));
        if is_innermost
            && back_idx > hdr
            && back_idx <= hdr + 4
            && plan.closing_at.get(&back_idx).map_or(0, |v| v.len()) == 1
        {
            if let Some(vp) = detect_loop_version_plan(
                func,
                blocks,
                &preds,
                hdr,
                back_idx,
                plan.by_hdr[&hdr].for_loop.as_ref(),
                hoist,
                safe_vec_stmts,
                safe_vec_calls,
                safe_ops,
            ) {
                if let Some(sl) = plan.by_hdr.get_mut(&hdr) {
                    sl.version = Some(vp);
                }
            }
        }
    }

    plan
}

fn prove_innermost_loop_simd(
    func: &MirFunction,
    blocks: &[MirBlock],
    hdr: usize,
    back_idx: usize,
    hoist: Option<&VecHoist>,
    swar_fns: &BTreeMap<String, LocalId>,
    single_const: &HashMap<LocalId, Option<i128>>,
) -> (bool, Option<u32>) {
    let MirValue::Local(cond_id) = &blocks[hdr]
        .terminator
        .as_ref()
        .and_then(|t| match t {
            MirTerminator::If { cond, .. } => Some(cond),
            _ => None,
        })
        .unwrap()
    else {
        return (false, None);
    };

    // Identify induction variable `iv < limit_val` in `hdr`.
    let mut guard_info: Option<(LocalId, MirValue)> = None;
    for st in &blocks[hdr].stmts {
        if let MirStmtKind::Assign {
            dest,
            value:
                MirRValue::BinaryOp {
                    op: BinOp::Lt,
                    left: MirValue::Local(iv),
                    right,
                },
        } = &st.kind
        {
            if dest == cond_id {
                guard_info = Some((*iv, right.clone()));
            }
        }
    }
    let Some((iv, limit_val)) = guard_info else {
        return (false, None);
    };

    // Collect all locals written anywhere in `hdr ..= back_idx`.
    let mut written_locals: HashSet<LocalId> = HashSet::new();
    for bi in hdr..=back_idx {
        for st in &blocks[bi].stmts {
            match &st.kind {
                MirStmtKind::Assign { dest, .. } => {
                    written_locals.insert(*dest);
                }
                MirStmtKind::DerefAssign { .. }
                | MirStmtKind::FieldDerefAssign { .. }
                | MirStmtKind::FieldAssign { .. }
                | MirStmtKind::GlobalStore { .. } => {
                    return (false, None);
                }
                _ => {}
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
            written_locals.insert(*d);
        }
    }

    // Verify `iv` is incremented ONLY at `back_idx` by constant `step` (`1` or `2`).
    let mut iv_step: Option<i128> = None;
    for bi in hdr..=back_idx {
        let mut add_tmp: HashMap<LocalId, i128> = HashMap::new();
        for st in &blocks[bi].stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                if let MirRValue::BinaryOp {
                    op: BinOp::Add,
                    left: MirValue::Local(l),
                    right: MirValue::Const(MirConst::Int(c, _)),
                } = value
                {
                    if *l == iv && (*c == 1 || *c == 2) {
                        add_tmp.insert(*dest, *c);
                    }
                }
                if *dest == iv {
                    if bi != back_idx || iv_step.is_some() {
                        return (false, None);
                    }
                    iv_step = match value {
                        MirRValue::Use(MirValue::Local(t)) => add_tmp.get(t).copied(),
                        MirRValue::BinaryOp {
                            op: BinOp::Add,
                            left: MirValue::Local(l),
                            right: MirValue::Const(MirConst::Int(c, _)),
                        } if *l == iv && (*c == 1 || *c == 2) => Some(*c),
                        _ => None,
                    };
                    if iv_step.is_none() {
                        return (false, None);
                    }
                }
            }
        }
    }
    let Some(step) = iv_step else {
        return (false, None);
    };

    // Map loop-local index expressions (`iv`, `iv + inv`, `inv + iv`, `(iv + inv1) + inv2`, `iv - 1`).
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum AffineIdx {
        IvPlusConst(i128),
        IvPlusInv(LocalId),
        IvPlusInv2(LocalId, LocalId),
        Other,
    }

    let is_invariant = |id: LocalId| !written_locals.contains(&id);
    let mut idx_expr: HashMap<LocalId, AffineIdx> = HashMap::new();
    idx_expr.insert(iv, AffineIdx::IvPlusConst(0));

    for bi in hdr..=back_idx {
        for st in &blocks[bi].stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                if *dest == iv {
                    continue;
                }
                let kind = match value {
                    MirRValue::Use(MirValue::Local(s)) => idx_expr.get(s).cloned(),
                    MirRValue::BinaryOp {
                        op: BinOp::Add,
                        left: MirValue::Local(l),
                        right: MirValue::Const(MirConst::Int(c, _)),
                    } if *l == iv => Some(AffineIdx::IvPlusConst(*c)),
                    MirRValue::BinaryOp {
                        op: BinOp::Sub,
                        left: MirValue::Local(l),
                        right: MirValue::Const(MirConst::Int(c, _)),
                    } if *l == iv => c.checked_neg().map(AffineIdx::IvPlusConst),
                    MirRValue::BinaryOp {
                        op: BinOp::Add,
                        left: MirValue::Local(l),
                        right: MirValue::Local(r),
                    } => {
                        if *l == iv && is_invariant(*r) {
                            Some(AffineIdx::IvPlusInv(*r))
                        } else if *r == iv && is_invariant(*l) {
                            Some(AffineIdx::IvPlusInv(*l))
                        } else if let (Some(AffineIdx::IvPlusInv(inv1)), true) =
                            (idx_expr.get(l), is_invariant(*r))
                        {
                            Some(AffineIdx::IvPlusInv2(*inv1, *r))
                        } else if let (Some(AffineIdx::IvPlusInv(inv1)), true) =
                            (idx_expr.get(r), is_invariant(*l))
                        {
                            Some(AffineIdx::IvPlusInv2(*inv1, *l))
                        } else {
                            Some(AffineIdx::Other)
                        }
                    }
                    _ => Some(AffineIdx::Other),
                };
                if let Some(k) = kind {
                    idx_expr.insert(*dest, k);
                }
            }
        }
    }

    // Track invariants defined outside the loop as `r * limit` (aligned row tiles, e.g. `i * n`, `k * n`).
    let limit_const: Option<i128> = match &limit_val {
        MirValue::Const(MirConst::Int(c, _)) => Some(*c),
        MirValue::Local(lid) => single_const.get(lid).copied().flatten(),
        _ => None,
    };
    let mut row_multiples: HashSet<LocalId> = HashSet::new();
    if let Some(n_lim) = limit_const.filter(|&c| c > 0) {
        for (bi, b) in blocks.iter().enumerate() {
            if (hdr..=back_idx).contains(&bi) {
                continue;
            }
            for st in &b.stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if !is_invariant(*dest) {
                        continue;
                    }
                    let is_mult = match value {
                        MirRValue::Use(MirValue::Local(s)) => row_multiples.contains(s),
                        MirRValue::BinaryOp {
                            op: BinOp::Mul,
                            left,
                            right,
                        } => {
                            let rc = match right {
                                MirValue::Const(MirConst::Int(c, _)) => Some(*c),
                                MirValue::Local(id) => single_const.get(id).copied().flatten(),
                                _ => None,
                            };
                            let lc = match left {
                                MirValue::Const(MirConst::Int(c, _)) => Some(*c),
                                MirValue::Local(id) => single_const.get(id).copied().flatten(),
                                _ => None,
                            };
                            rc == Some(n_lim) || lc == Some(n_lim)
                        }
                        _ => false,
                    };
                    if is_mult {
                        row_multiples.insert(*dest);
                    }
                }
            }
        }
    }

    // Collect all Vec accesses `(vec_key, AffineIdx, is_write)` in `hdr ..= back_idx` and reject unsafe calls.
    // `vec_key`: `(is_local, root_local_id.0)`. Written parameter Vecs must be in `restrict_params`;
    // read-only hoisted parameter Vecs cannot alias any written `restrict` parameter or fresh local `Vec`.
    let resolve_hoisted = |base: &MirValue, bb_id: u32, is_write: bool| -> Option<(bool, u32)> {
        let hoist = hoist?;
        if let Some(p) = hoist.param_for(base) {
            if !is_write || hoist.restrict_params.contains(&p) {
                return Some((false, p.0));
            }
            return None;
        }
        if let Some(lp) = hoist.local_for(base, bb_id) {
            if !is_write || lp.is_restrict {
                return Some((true, lp.root.0));
            }
        }
        None
    };
    let classify_idx = |v: &MirValue| -> AffineIdx {
        match v {
            MirValue::Local(id) => idx_expr.get(id).cloned().unwrap_or(AffineIdx::Other),
            _ => AffineIdx::Other,
        }
    };

    let mut accesses: Vec<((bool, u32), AffineIdx, bool)> = Vec::new();
    for bi in hdr..=back_idx {
        let bb_id = blocks[bi].id.0;
        for st in &blocks[bi].stmts {
            match &st.kind {
                MirStmtKind::Assign {
                    value: MirRValue::IndexAccess { base, index, .. },
                    ..
                } => {
                    let base_is_vec = matches!(
                        base,
                        MirValue::Local(id)
                            if matches!(func.locals.get(id.0 as usize).map(|l| &l.ty), Some(MirType::Vec(_)))
                    );
                    if base_is_vec {
                        let Some(vk) = resolve_hoisted(base, bb_id, false) else {
                            return (false, None);
                        };
                        accesses.push((vk, classify_idx(index), false));
                    } else {
                        return (false, None);
                    }
                }
                MirStmtKind::IndexStore { base, index, .. } => {
                    let Some(vk) = resolve_hoisted(base, bb_id, true) else {
                        return (false, None);
                    };
                    accesses.push((vk, classify_idx(index), true));
                }
                _ => {}
            }
        }
        if let Some(MirTerminator::Call {
            func: callee, args, ..
        }) = &blocks[bi].terminator
        {
            let Some(cn) = CBackend::callee_name(callee) else {
                return (false, None);
            };
            if cn.starts_with("build_hvec_get_") && args.len() == 2 {
                let Some(vk) = resolve_hoisted(&args[0], bb_id, false) else {
                    return (false, None);
                };
                accesses.push((vk, classify_idx(&args[1]), false));
            } else if cn.starts_with("build_hvec_set_") && args.len() == 3 {
                let Some(vk) = resolve_hoisted(&args[0], bb_id, true) else {
                    return (false, None);
                };
                accesses.push((vk, classify_idx(&args[1]), true));
            } else if cn == "build_hvec_len" && args.len() == 1 {
                if resolve_hoisted(&args[0], bb_id, false).is_none() {
                    return (false, None);
                }
            } else if swar_fns.contains_key(cn) || is_pure_math_call(cn) {
                // Pure register / math intrinsic call.
            } else {
                return (false, None);
            }
        }
    }

    let writes: Vec<&((bool, u32), AffineIdx, bool)> = accesses.iter().filter(|a| a.2).collect();

    let ivdep = if writes.is_empty() {
        // Case 1: Zero memory writes in loop -> zero loop-carried memory dependencies!
        !accesses.is_empty()
    } else if step == 1 {
        // Case 2: Unit-stride writes; check all accesses on each written vector.
        let limit_local = match &limit_val {
            MirValue::Local(lid) if is_invariant(*lid) => Some(*lid),
            _ => None,
        };
        let mut all_ok = true;
        for &&(w_vk, ref w_idx, _) in &writes {
            for &(a_vk, ref a_idx, _) in &accesses {
                if a_vk != w_vk {
                    continue;
                }
                if w_idx == a_idx && !matches!(w_idx, AffineIdx::Other) {
                    continue;
                }
                // Butterfly disjointness: `iv + start` vs `(iv + start) + half` when `iv < half`.
                let butterfly_pair = match (w_idx, a_idx, limit_local) {
                    (AffineIdx::IvPlusInv(s1), AffineIdx::IvPlusInv2(s2, h2), Some(lim_id))
                    | (AffineIdx::IvPlusInv2(s2, h2), AffineIdx::IvPlusInv(s1), Some(lim_id)) => {
                        *s1 == *s2 && *h2 == lim_id
                    }
                    _ => false,
                };
                if butterfly_pair {
                    continue;
                }
                // Row-tile disjointness: `iv + row_i` vs `iv + row_k` where both `row_i` and `row_k`
                // are exact multiples of `limit_const` (`0 <= iv < limit_const`).
                let row_tile_pair = match (w_idx, a_idx) {
                    (AffineIdx::IvPlusInv(r1), AffineIdx::IvPlusInv(r2)) => {
                        row_multiples.contains(r1) && row_multiples.contains(r2)
                    }
                    _ => false,
                };
                if row_tile_pair {
                    continue;
                }
                all_ok = false;
                break;
            }
            if !all_ok {
                break;
            }
        }
        all_ok
    } else if step == 2 {
        // Case 3: Red-Black stride-2 parity disjointness (`u[i]` written, `u[i-1]` / `u[i+1]` read).
        writes.iter().all(|&&(w_vk, ref w_idx, _)| {
            matches!(w_idx, AffineIdx::IvPlusConst(0))
                && accesses.iter().all(|&(a_vk, ref a_idx, is_w)| {
                    a_vk != w_vk
                        || (is_w && matches!(a_idx, AffineIdx::IvPlusConst(0)))
                        || (!is_w && matches!(a_idx, AffineIdx::IvPlusConst(-1 | 1)))
                })
        })
    } else {
        false
    };

    let has_float_write = writes.iter().any(|&&(w_vk, _, _)| {
        // `w_vk` is `(is_local, root_local_id.0)` from `resolve_hoisted`.
        let elem_ty = if !w_vk.0 {
            hoist.and_then(|h| h.elems.get(&LocalId(w_vk.1)))
        } else {
            hoist.and_then(|h| h.locals.get(&w_vk.1).map(|lp| &lp.elem))
        };
        matches!(elem_ty, Some(MirType::Float(_)))
    });

    let total_stmts: usize = (hdr..=back_idx).map(|bi| blocks[bi].stmts.len()).sum();
    let has_div = (hdr..=back_idx).any(|bi| {
        blocks[bi].stmts.iter().any(|st| {
            matches!(
                st.kind,
                MirStmtKind::Assign {
                    value: MirRValue::BinaryOp {
                        op: BinOp::Div | BinOp::Rem,
                        ..
                    },
                    ..
                }
            )
        })
    });
    // Suppress `#pragma GCC ivdep` on tiny-trip heavy-body integer loops (e.g. 8-channel fixed-point
    // biquad/modal banks) where GCC mis-vectorizes 64-bit integer ops into slow AVX2 emulation
    // instead of scalar-replacing stack arrays and CSE-ing invariant channels.
    let ivdep = if limit_const.is_some_and(|c| c <= 8) && total_stmts > 24 && !has_float_write {
        false
    } else {
        ivdep
    };

    let unroll = if ivdep && step == 1 && !has_div && total_stmts <= 24 {
        match limit_const {
            Some(c @ (4 | 8 | 16)) => Some(c as u32),
            Some(c) if c >= 32 && c % 16 == 0 && writes.is_empty() => Some(16),
            Some(c) if c >= 32 && c % 8 == 0 && writes.is_empty() => Some(8),
            Some(c)
                if c >= 64
                    && c % 4 == 0
                    && !writes.is_empty()
                    && !has_float_write
                    && back_idx > hdr + 1 =>
            {
                Some(4)
            }
            _ => None,
        }
    } else if accesses.is_empty() && step == 1 && total_stmts <= 24 {
        match limit_const {
            Some(c @ 2..=16) => Some(c as u32),
            _ => None,
        }
    } else {
        None
    };

    (ivdep, unroll)
}

/// Detect outer geometric stage loops (`len = 2; while len <= N { ... len *= 2 }`, `N <= 1024`)
/// such as radix-2 NTT / FFT / FWHT stages (`<= 10` trips) so GCC fully peels constant strides.
fn detect_geometric_stage_loop_unroll(
    blocks: &[MirBlock],
    hdr: usize,
    back_idx: usize,
    single_const: &HashMap<LocalId, Option<i128>>,
) -> Option<u32> {
    let Some(MirTerminator::If {
        cond: MirValue::Local(cid),
        ..
    }) = &blocks[hdr].terminator
    else {
        return None;
    };
    let mut guard: Option<(LocalId, i128)> = None;
    for st in &blocks[hdr].stmts {
        if let MirStmtKind::Assign {
            dest,
            value:
                MirRValue::BinaryOp {
                    op: op @ (BinOp::Le | BinOp::Lt),
                    left: MirValue::Local(iv),
                    right,
                },
        } = &st.kind
        {
            if dest == cid {
                let lim = match right {
                    MirValue::Const(MirConst::Int(c, _)) => Some(*c),
                    MirValue::Local(rid) => single_const.get(rid).copied().flatten(),
                    _ => None,
                }?;
                let hi = if matches!(op, BinOp::Le) {
                    lim
                } else {
                    lim - 1
                };
                if (2..=1024).contains(&hi) {
                    guard = Some((*iv, hi));
                }
            }
        }
    }
    let (iv, hi) = guard?;
    // Verify `iv` is doubled (`iv * 2`, `iv << 1`, or `iv + iv`) at `back_idx` and untouched elsewhere in body.
    let mut doubled = false;
    for bi in hdr..=back_idx {
        let mut dbl_tmps: HashSet<LocalId> = HashSet::new();
        for st in &blocks[bi].stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                let is_dbl = match value {
                    MirRValue::BinaryOp {
                        op: BinOp::Mul,
                        left: MirValue::Local(l),
                        right: MirValue::Const(MirConst::Int(2, _)),
                    }
                    | MirRValue::BinaryOp {
                        op: BinOp::Mul,
                        left: MirValue::Const(MirConst::Int(2, _)),
                        right: MirValue::Local(l),
                    }
                    | MirRValue::BinaryOp {
                        op: BinOp::Shl,
                        left: MirValue::Local(l),
                        right: MirValue::Const(MirConst::Int(1, _)),
                    } if *l == iv => true,
                    MirRValue::BinaryOp {
                        op: BinOp::Add,
                        left: MirValue::Local(l),
                        right: MirValue::Local(r),
                    } if *l == iv && *r == iv => true,
                    _ => false,
                };
                if is_dbl {
                    dbl_tmps.insert(*dest);
                }
                if *dest == iv {
                    if bi == back_idx
                        && (dbl_tmps.contains(dest)
                            || matches!(value, MirRValue::Use(MirValue::Local(t)) if dbl_tmps.contains(t)))
                    {
                        doubled = true;
                    } else {
                        return None;
                    }
                }
            }
        }
    }
    if !doubled {
        return None;
    }
    let stages = (128 - (hi as u128).leading_zeros()).clamp(2, 10);
    Some(stages)
}

/// Sink redundant inner-loop Mersenne bitmasks (`& ((1 << k) - 1)`, `8 <= k <= 62`) out of
/// proven non-trapping modular `+`/`-`/`*`/`^`/`|` recurrences (LCG `seed`, FNV-1a `hash`/`hsum`)
/// to single-predecessor loop exits, using `uint64_t` modular arithmetic inside the loop.
#[allow(clippy::too_many_arguments)]
fn prove_mersenne_loop_sinks(
    func: &MirFunction,
    blocks: &[MirBlock],
    preds: &[Vec<usize>],
    bidx: &HashMap<u32, usize>,
    hdrs_inner_first: &[usize],
    single_const: &HashMap<LocalId, Option<i128>>,
    safe_ops: &HashMap<(u32, usize), SafeOp>,
    plan: &mut FnLoopPlan,
) {
    let mut escaped: HashSet<LocalId> = HashSet::new();
    for b in blocks {
        for st in &b.stmts {
            if let MirStmtKind::Assign { value, .. } = &st.kind {
                if let MirRValue::Ref { place, .. } | MirRValue::AddressOf { place, .. } = value {
                    escaped.insert(place.local);
                }
            }
        }
    }
    let eval_c = |v: &MirValue| -> Option<i128> {
        match v {
            MirValue::Const(MirConst::Int(c, _)) => Some(*c),
            MirValue::Local(id) => single_const.get(id).copied().flatten(),
            _ => None,
        }
    };
    let mersenne_bits = |m: i128| -> Option<u32> {
        if m < 255 {
            return None;
        }
        let mp1 = (m as u128).checked_add(1)?;
        if !mp1.is_power_of_two() {
            return None;
        }
        let k = mp1.trailing_zeros();
        (8..=62).contains(&k).then_some(k)
    };
    let already_sunk_accs: std::cell::RefCell<HashSet<LocalId>> =
        std::cell::RefCell::new(HashSet::new());

    for &hdr in hdrs_inner_first {
        let Some(sl) = plan.by_hdr.get(&hdr).cloned() else {
            continue;
        };
        let back_idx = sl.back_idx;
        let Some(&else_idx) = bidx.get(&sl.else_block.0) else {
            continue;
        };
        // Exit block must have `hdr` as its sole CFG predecessor so exit mask runs iff loop exits.
        if preds[else_idx].as_slice() != [hdr] {
            continue;
        }
        // Reject loops containing Return / Assert / Drop terminators.
        if (hdr..=back_idx).any(|bi| {
            matches!(
                blocks[bi].terminator,
                Some(
                    MirTerminator::Return(_)
                        | MirTerminator::Assert { .. }
                        | MirTerminator::Drop { .. }
                )
            )
        }) {
            continue;
        }

        let body_indices: Vec<usize> = (hdr..=back_idx).collect();
        let used_outside = collect_local_uses_outside_blocks(blocks, &body_indices);

        // Count definitions and collect candidate `i64` accumulators written inside `hdr ..= back_idx`.
        let mut def_blocks: BTreeMap<u32, Vec<(usize, usize)>> = BTreeMap::new();
        let mut call_defs: HashSet<LocalId> = HashSet::new();
        for bi in hdr..=back_idx {
            for (si, st) in blocks[bi].stmts.iter().enumerate() {
                if let MirStmtKind::Assign { dest, .. } = &st.kind {
                    def_blocks.entry(dest.0).or_default().push((bi, si));
                }
            }
            if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
                call_defs.insert(*d);
            }
        }

        for (&acc_u32, defs) in &def_blocks {
            let acc = LocalId(acc_u32);
            if already_sunk_accs.borrow().contains(&acc)
                || call_defs.contains(&acc)
                || escaped.contains(&acc)
                || !func.locals.get(acc.0 as usize).is_some_and(|l| {
                    !l.is_param
                        && matches!(l.ty, MirType::Int(crate::codegen::ir::IntSize::I64, true))
                })
            {
                continue;
            }

            // Every definition of `acc` inside `hdr ..= back_idx` must be masked by the same Mersenne `M`.
            let mut mask_opt: Option<(i128, u32)> = None;
            let mut mask_stmts: HashMap<(u32, usize), bool> = HashMap::new();
            let mut mask_temps: HashSet<LocalId> = HashSet::new();
            let mut defs_ok = true;

            for &(bi, si) in defs {
                let MirStmtKind::Assign { value, .. } = &blocks[bi].stmts[si].kind else {
                    defs_ok = false;
                    break;
                };
                let found_m: Option<(i128, u32, (u32, usize), bool, Option<LocalId>)> = match value
                {
                    MirRValue::BinaryOp {
                        op: BinOp::BitAnd,
                        left,
                        right,
                    } => {
                        if let Some(m) = eval_c(right) {
                            mersenne_bits(m).map(|k| (m, k, (blocks[bi].id.0, si), true, None))
                        } else if let Some(m) = eval_c(left) {
                            mersenne_bits(m).map(|k| (m, k, (blocks[bi].id.0, si), false, None))
                        } else {
                            None
                        }
                    }
                    MirRValue::Use(MirValue::Local(tmp)) if *tmp != acc => {
                        if def_blocks.get(&tmp.0).map(|v| v.len()) == Some(1)
                            && !used_outside.contains(tmp)
                        {
                            let (t_bi, t_si) = def_blocks[&tmp.0][0];
                            if t_bi == bi && t_si < si {
                                if let MirStmtKind::Assign {
                                    value:
                                        MirRValue::BinaryOp {
                                            op: BinOp::BitAnd,
                                            left,
                                            right,
                                        },
                                    ..
                                } = &blocks[t_bi].stmts[t_si].kind
                                {
                                    if let Some(m) = eval_c(right) {
                                        mersenne_bits(m).map(|k| {
                                            (m, k, (blocks[t_bi].id.0, t_si), true, Some(*tmp))
                                        })
                                    } else if let Some(m) = eval_c(left) {
                                        mersenne_bits(m).map(|k| {
                                            (m, k, (blocks[t_bi].id.0, t_si), false, Some(*tmp))
                                        })
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                let Some((m, k, m_loc, keep_left, tmp_opt)) = found_m else {
                    defs_ok = false;
                    break;
                };
                if let Some((prev_m, _)) = mask_opt {
                    if prev_m != m {
                        defs_ok = false;
                        break;
                    }
                } else {
                    mask_opt = Some((m, k));
                }
                mask_stmts.insert(m_loc, keep_left);
                if let Some(t) = tmp_opt {
                    mask_temps.insert(t);
                }
            }
            let Some((mask_m, mask_k)) = mask_opt else {
                continue;
            };
            if !defs_ok {
                continue;
            }
            // Don't touch already-rewritten statements from an inner loop.
            if mask_stmts
                .keys()
                .any(|loc| plan.elided_mask_keep_left.contains_key(loc))
            {
                continue;
            }

            // Forward taint propagation inside `hdr ..= back_idx`.
            let mut tainted: HashSet<LocalId> = HashSet::new();
            tainted.insert(acc);
            let mut shr_temps: HashMap<LocalId, u32> = HashMap::new();
            let mut cand_wrap: HashSet<(u32, usize)> = HashSet::new();
            let mut cand_elide: HashMap<(u32, usize), bool> = mask_stmts.clone();
            let mut valid = true;

            for _iter in 0..6 {
                let prev_t_len = tainted.len();
                let prev_s_len = shr_temps.len();
                cand_wrap.clear();

                for bi in hdr..=back_idx {
                    let bb_id = blocks[bi].id.0;
                    // Check terminator does not read any tainted or shr_temp local.
                    let val_bad = |v: &MirValue,
                                   tset: &HashSet<LocalId>,
                                   sset: &HashMap<LocalId, u32>|
                     -> bool {
                        matches!(v, MirValue::Local(id) if tset.contains(id) || sset.contains_key(id))
                    };
                    let term_bad = match &blocks[bi].terminator {
                        Some(MirTerminator::If { cond, .. })
                        | Some(MirTerminator::Switch { value: cond, .. }) => {
                            val_bad(cond, &tainted, &shr_temps)
                        }
                        Some(MirTerminator::Call { func: cf, args, .. }) => {
                            val_bad(cf, &tainted, &shr_temps)
                                || args.iter().any(|a| val_bad(a, &tainted, &shr_temps))
                        }
                        _ => false,
                    };
                    if term_bad {
                        valid = false;
                        break;
                    }

                    for (si, st) in blocks[bi].stmts.iter().enumerate() {
                        match &st.kind {
                            MirStmtKind::Assign { dest, value } => {
                                if *dest == acc
                                    && mask_temps.is_empty()
                                    && mask_stmts.contains_key(&(bb_id, si))
                                {
                                    // Direct `acc = expr & M`.
                                    continue;
                                }
                                if mask_stmts.contains_key(&(bb_id, si)) {
                                    // `tmp = expr & M` feeding `acc = tmp`.
                                    continue;
                                }
                                if *dest == acc
                                    && matches!(value, MirRValue::Use(MirValue::Local(t)) if mask_temps.contains(t))
                                {
                                    continue;
                                }
                                // Check if `value` reads any `mask_temps` (forbidden other than `acc = tmp`).
                                if rvalue_reads_any(value, &mask_temps) {
                                    valid = false;
                                    break;
                                }
                                // Check if `value` reads any `shr_temps`.
                                let shr_hit: Vec<LocalId> = shr_temps
                                    .keys()
                                    .copied()
                                    .filter(|sid| {
                                        let mut one = HashSet::new();
                                        one.insert(*sid);
                                        rvalue_reads_any(value, &one)
                                    })
                                    .collect();
                                if !shr_hit.is_empty() {
                                    if shr_hit.len() > 1
                                        || rvalue_reads_any(value, &tainted)
                                        || tainted.contains(dest)
                                    {
                                        valid = false;
                                        break;
                                    }
                                    let sid = shr_hit[0];
                                    let sh = shr_temps[&sid];
                                    let shr_clean = match value {
                                        MirRValue::BinaryOp {
                                            op: BinOp::BitAnd,
                                            left,
                                            right,
                                        } => {
                                            let m2_opt = if matches!(left, MirValue::Local(l) if *l == sid)
                                            {
                                                eval_c(right)
                                            } else if matches!(right, MirValue::Local(r) if *r == sid)
                                            {
                                                eval_c(left)
                                            } else {
                                                None
                                            };
                                            m2_opt.is_some_and(|m2| {
                                                m2 >= 0 && ((m2 as u128) << sh) <= (mask_m as u128)
                                            })
                                        }
                                        MirRValue::BinaryOp {
                                            op: BinOp::Rem,
                                            left: MirValue::Local(l),
                                            right,
                                        } if *l == sid => eval_c(right).is_some_and(|p2| {
                                            p2 > 1
                                                && (p2 as u128).is_power_of_two()
                                                && matches!(
                                                    safe_ops.get(&(bb_id, si)),
                                                    Some(
                                                        SafeOp::NarrowU32ConstRem(_)
                                                            | SafeOp::UnsignedConstRem(_)
                                                    )
                                                )
                                                && (((p2 - 1) as u128) << sh) <= (mask_m as u128)
                                        }),
                                        _ => false,
                                    };
                                    if !shr_clean {
                                        valid = false;
                                        break;
                                    }
                                    continue;
                                }

                                if !rvalue_reads_any(value, &tainted) {
                                    continue;
                                }

                                // Any derived tainted/shr local `*dest != acc` must be single-def,
                                // non-escaping, i64, local to this single block `bi`, and dead outside loop!
                                let dest_ok = *dest != acc
                                    && !escaped.contains(dest)
                                    && !used_outside.contains(dest)
                                    && def_blocks.get(&dest.0).map(|v| v.len()) == Some(1)
                                    && func.locals.get(dest.0 as usize).is_some_and(|l| {
                                        !l.is_param
                                            && matches!(
                                                l.ty,
                                                MirType::Int(
                                                    crate::codegen::ir::IntSize::I64,
                                                    true
                                                )
                                            )
                                    });
                                if !dest_ok {
                                    valid = false;
                                    break;
                                }

                                match value {
                                    MirRValue::Use(MirValue::Local(_)) => {
                                        tainted.insert(*dest);
                                    }
                                    MirRValue::BinaryOp {
                                        op: BinOp::Add | BinOp::Sub | BinOp::Mul,
                                        ..
                                    } => {
                                        if !safe_ops.contains_key(&(bb_id, si)) {
                                            valid = false;
                                            break;
                                        }
                                        cand_wrap.insert((bb_id, si));
                                        tainted.insert(*dest);
                                    }
                                    MirRValue::BinaryOp {
                                        op: BinOp::BitXor | BinOp::BitOr,
                                        ..
                                    } => {
                                        tainted.insert(*dest);
                                    }
                                    MirRValue::BinaryOp {
                                        op: BinOp::Shl,
                                        right,
                                        ..
                                    } => {
                                        if eval_c(right).is_some_and(|sh| (0..63).contains(&sh)) {
                                            tainted.insert(*dest);
                                        } else {
                                            valid = false;
                                            break;
                                        }
                                    }
                                    MirRValue::BinaryOp {
                                        op: BinOp::BitAnd,
                                        left,
                                        right,
                                    } => {
                                        let m2_opt = eval_c(right).or_else(|| eval_c(left));
                                        if m2_opt.is_some_and(|m2| m2 >= 0 && m2 <= mask_m) {
                                            // Masked to `<= k` bits -> clean!
                                        } else {
                                            tainted.insert(*dest);
                                        }
                                    }
                                    MirRValue::BinaryOp {
                                        op: BinOp::Shr,
                                        left: MirValue::Local(lid),
                                        right,
                                    } if tainted.contains(lid) => {
                                        if let Some(sh) = eval_c(right)
                                            .filter(|&sh| sh >= 0 && (sh as u32) < mask_k)
                                        {
                                            shr_temps.insert(*dest, sh as u32);
                                        } else {
                                            valid = false;
                                            break;
                                        }
                                    }
                                    MirRValue::BinaryOp {
                                        op: BinOp::Div,
                                        left: MirValue::Local(lid),
                                        ..
                                    } if tainted.contains(lid) => {
                                        if let Some(SafeOp::UnsignedShiftDiv(sh)) =
                                            safe_ops.get(&(bb_id, si))
                                        {
                                            if *sh < mask_k {
                                                shr_temps.insert(*dest, *sh);
                                            } else {
                                                valid = false;
                                                break;
                                            }
                                        } else {
                                            valid = false;
                                            break;
                                        }
                                    }
                                    _ => {
                                        valid = false;
                                        break;
                                    }
                                }
                            }
                            MirStmtKind::StorageLive(_)
                            | MirStmtKind::StorageDead(_)
                            | MirStmtKind::Nop => {}
                            other => {
                                // Check no tainted/shr local is read by `IndexStore`, `DerefAssign`, etc.
                                let touches = match other {
                                    MirStmtKind::IndexStore {
                                        base, index, value, ..
                                    } => {
                                        val_bad(base, &tainted, &shr_temps)
                                            || val_bad(index, &tainted, &shr_temps)
                                            || rvalue_reads_any(value, &tainted)
                                    }
                                    MirStmtKind::DerefAssign { ptr, value }
                                    | MirStmtKind::FieldDerefAssign { ptr, value, .. } => {
                                        tainted.contains(ptr)
                                            || shr_temps.contains_key(ptr)
                                            || rvalue_reads_any(value, &tainted)
                                    }
                                    MirStmtKind::FieldAssign { base, value, .. } => {
                                        tainted.contains(base)
                                            || shr_temps.contains_key(base)
                                            || rvalue_reads_any(value, &tainted)
                                    }
                                    MirStmtKind::GlobalStore { value, .. } => {
                                        rvalue_reads_any(value, &tainted)
                                    }
                                    _ => true,
                                };
                                if touches {
                                    valid = false;
                                    break;
                                }
                            }
                        }
                    }
                    if !valid {
                        break;
                    }
                }
                if !valid || (tainted.len() == prev_t_len && shr_temps.len() == prev_s_len) {
                    break;
                }
            }
            if !valid {
                continue;
            }

            // Verify every derived local in `tainted \ {acc}` and `shr_temps` is used ONLY in its own def block!
            for &derived in tainted
                .iter()
                .filter(|&&x| x != acc)
                .chain(shr_temps.keys())
            {
                let (d_bi, d_si) = def_blocks[&derived.0][0];
                let mut one = HashSet::new();
                one.insert(derived);
                for bi in hdr..=back_idx {
                    for (si, st) in blocks[bi].stmts.iter().enumerate() {
                        let reads = match &st.kind {
                            MirStmtKind::Assign { value, .. } => rvalue_reads_any(value, &one),
                            _ => false,
                        };
                        if reads && !(bi == d_bi && si > d_si) {
                            valid = false;
                            break;
                        }
                    }
                    if !valid {
                        break;
                    }
                }
                if !valid {
                    break;
                }
            }
            if !valid {
                continue;
            }

            // Also elide any single-use `mid = expr & M` in the same block whose ONLY reader is a `tainted` op
            // (e.g. `mix = (...) & mod_mask; hash = ((hash ^ mix) * P) & mod_mask`).
            for bi in hdr..=back_idx {
                let bb_id = blocks[bi].id.0;
                for (si, st) in blocks[bi].stmts.iter().enumerate() {
                    if cand_elide.contains_key(&(bb_id, si)) {
                        continue;
                    }
                    if let MirStmtKind::Assign {
                        dest: mid,
                        value:
                            MirRValue::BinaryOp {
                                op: BinOp::BitAnd,
                                left,
                                right,
                            },
                    } = &st.kind
                    {
                        let keep_l_opt = if eval_c(right) == Some(mask_m) {
                            Some(true)
                        } else if eval_c(left) == Some(mask_m) {
                            Some(false)
                        } else {
                            None
                        };
                        if let Some(keep_l) = keep_l_opt {
                            if !used_outside.contains(mid)
                                && def_blocks.get(&mid.0).map(|v| v.len()) == Some(1)
                            {
                                let mut one = HashSet::new();
                                one.insert(*mid);
                                let mut uses_ok = true;
                                let mut use_cnt = 0usize;
                                for obi in hdr..=back_idx {
                                    for (osi, ost) in blocks[obi].stmts.iter().enumerate() {
                                        if let MirStmtKind::Assign {
                                            dest: udest,
                                            value: uval,
                                        } = &ost.kind
                                        {
                                            if rvalue_reads_any(uval, &one) {
                                                use_cnt += 1;
                                                if !(obi == bi
                                                    && osi > si
                                                    && tainted.contains(udest)
                                                    && matches!(
                                                        uval,
                                                        MirRValue::BinaryOp {
                                                            op: BinOp::BitXor
                                                                | BinOp::BitOr
                                                                | BinOp::Add
                                                                | BinOp::Sub
                                                                | BinOp::Mul,
                                                            ..
                                                        }
                                                    ))
                                                {
                                                    uses_ok = false;
                                                }
                                            }
                                        }
                                    }
                                }
                                if uses_ok && use_cnt >= 1 {
                                    cand_elide.insert((bb_id, si), keep_l);
                                }
                            }
                        }
                    }
                }
            }

            already_sunk_accs.borrow_mut().insert(acc);
            plan.wrapping_u64_stmts.extend(cand_wrap);
            plan.elided_mask_keep_left.extend(cand_elide);
            if used_outside.contains(&acc) {
                plan.exit_masks
                    .entry(sl.else_block.0)
                    .or_default()
                    .push((acc, mask_m as i64));
            }
        }
    }
}

impl CBackend {
    /// Emit C attributes (`static inline __attribute__((always_inline))`, `const`, `pure`, `hot`)
    /// before the return type of `func` at `-O 3`.
    pub(super) fn emit_o3_fn_attributes(&mut self, func: &MirFunction) {
        if self.opt_level < 3 {
            return;
        }
        let fname = func.name.as_ref();
        let mut attrs: Vec<&str> = Vec::new();
        if self.opt3_info.always_inline_fns.contains(fname) {
            attrs.push("always_inline");
        }
        if self.opt3_info.const_fns.contains(fname) {
            attrs.push("const");
        } else if self.opt3_info.pure_fns.contains(fname) {
            attrs.push("pure");
        }
        if self.opt3_info.hot_fns.contains(fname) {
            attrs.push("hot");
        }
        if !attrs.is_empty() {
            write!(self.output, "BL_ATTR({}) ", attrs.join(", ")).unwrap();
        }
    }

    /// Check whether a single basic block `blk` can be evaluated speculatively without trapping,
    /// returning `(dead_temp_lines, final_assigns)` where `final_assigns` are `<= 2` live scalar
    /// assignments `(dest_local, rhs_c_expr)`!
    fn eval_pure_diamond_arm(
        &mut self,
        blk: &MirBlock,
        locals: &[MirLocal],
        used_after_join: &HashSet<LocalId>,
    ) -> Option<(Vec<String>, Vec<(LocalId, String)>)> {
        let mut temp_lines: Vec<String> = Vec::new();
        let mut live_assigns: Vec<(LocalId, String)> = Vec::new();
        let mut written_live: HashSet<LocalId> = HashSet::new();

        // Check terminator: either `Goto(_)` or a proven-in-bounds hoisted `build_hvec_get_*`?
        // (For scalar arms, terminator must be `Goto(_)`.)
        if !matches!(blk.terminator, Some(MirTerminator::Goto(_))) {
            return None;
        }
        if blk.stmts.len() > 8 {
            return None;
        }

        let prev_bb = self.current_block_id;
        self.current_block_id = blk.id.0;

        for (si, st) in blk.stmts.iter().enumerate() {
            match &st.kind {
                MirStmtKind::Assign { dest, value } => {
                    // Reject array/struct/string/void destinations that require special statement emission.
                    let Some(d_loc) = locals.get(dest.0 as usize) else {
                        self.current_block_id = prev_bb;
                        return None;
                    };
                    if !matches!(
                        d_loc.ty,
                        MirType::Int(..) | MirType::Float(..) | MirType::Bool
                    ) {
                        self.current_block_id = prev_bb;
                        return None;
                    }
                    let safe_op = self.current_safe_ops.get(&(blk.id.0, si)).copied();
                    let spec_vec = self
                        .current_speculatable_vec_stmts
                        .contains(&(blk.id.0, si));
                    if !self.is_speculatable_rvalue(value, locals, safe_op, spec_vec) {
                        self.current_block_id = prev_bb;
                        return None;
                    }
                    // Ensure RHS does not read an earlier `written_live` variable from this arm.
                    if rvalue_reads_any(value, &written_live) {
                        self.current_block_id = prev_bb;
                        return None;
                    }
                    self.current_stmt_safe = safe_op;
                    self.current_vec_bounds_safe = spec_vec;
                    let Ok(rhs_c) = self.rvalue_to_c(value, locals) else {
                        self.current_stmt_safe = None;
                        self.current_vec_bounds_safe = false;
                        self.current_block_id = prev_bb;
                        return None;
                    };
                    self.current_stmt_safe = None;
                    self.current_vec_bounds_safe = false;

                    if used_after_join.contains(dest) {
                        if written_live.contains(dest) || live_assigns.len() >= 6 {
                            self.current_block_id = prev_bb;
                            return None;
                        }
                        written_live.insert(*dest);
                        live_assigns.push((*dest, rhs_c));
                    } else {
                        let dname = self.local_name(*dest, locals);
                        temp_lines.push(format!("{dname} = {rhs_c};"));
                    }
                }
                MirStmtKind::StorageLive(_) | MirStmtKind::StorageDead(_) | MirStmtKind::Nop => {}
                _ => {
                    self.current_block_id = prev_bb;
                    return None;
                }
            }
        }

        self.current_block_id = prev_bb;
        Some((temp_lines, live_assigns))
    }

    /// Also allow a diamond arm consisting of a proven-in-bounds hoisted `build_hvec_get_*` call
    /// in block `b1` jumping to pure block `b2` (`L06` `if w == 1 { acc = acc + x[c0]; }`!).
    fn eval_vec_get_plus_pure_arm(
        &mut self,
        b1: &MirBlock,
        blocks: &[MirBlock],
        bidx: &HashMap<u32, usize>,
        in_deg: &HashMap<u32, usize>,
        locals: &[MirLocal],
        used_after_join: &HashSet<LocalId>,
    ) -> Option<(BlockId, usize, Vec<String>, Vec<(LocalId, String)>)> {
        // Case A: single block `b1` ending in `Goto(join)`.
        if let Some(MirTerminator::Goto(join_bb)) = &b1.terminator {
            let (temps, lives) = self.eval_pure_diamond_arm(b1, locals, used_after_join)?;
            return Some((*join_bb, 1, temps, lives));
        }
        // Case B: `b1` ends in a proven-in-bounds hoisted `build_hvec_get_*` jumping to `b2` (`in_deg == 1`),
        // and `b2` ends in `Goto(join)`.
        if let Some(MirTerminator::Call {
            func: callee,
            args,
            dest: Some(get_dest),
            target: Some(b2_id),
            ..
        }) = &b1.terminator
        {
            if used_after_join.contains(get_dest) || in_deg.get(&b2_id.0) != Some(&1) {
                return None;
            }
            let cn = Self::callee_name(callee)?;
            if !cn.starts_with("build_hvec_get_")
                || !self.current_speculatable_vec_calls.contains(&b1.id.0)
            {
                return None;
            }
            let &b2_idx = bidx.get(&b2_id.0)?;
            let b2 = &blocks[b2_idx];
            let Some(MirTerminator::Goto(join_bb)) = &b2.terminator else {
                return None;
            };

            // Evaluate `b1`'s pure index temps + hoisted get, then `b2`'s pure statements!
            let dummy_b1 = MirBlock {
                id: b1.id,
                label: None,
                stmts: b1.stmts.clone(),
                terminator: Some(MirTerminator::Goto(*b2_id)),
            };
            let (mut temps1, lives1) =
                self.eval_pure_diamond_arm(&dummy_b1, locals, used_after_join)?;
            if !lives1.is_empty() {
                return None;
            }

            let prev_bb = self.current_block_id;
            self.current_block_id = b1.id.0;
            self.current_vec_bounds_safe = true;
            let get_code = self.hoisted_get_call(cn, args, Some(*get_dest), locals)?;
            self.current_vec_bounds_safe = false;
            self.current_block_id = prev_bb;

            temps1.push(get_code.trim().to_string());
            let (temps2, lives2) = self.eval_pure_diamond_arm(b2, locals, used_after_join)?;
            temps1.extend(temps2);
            return Some((*join_bb, 2, temps1, lives2));
        }

        // Case C: `b1` ends in a 1-level nested pure `If` diamond (`span = 2` or `3`) converging at `join_bb`
        // (e.g. `else { fault += 1; if state == 7 { state = 0; } else { state = (state + 1) & 7; } }`).
        let Some(MirTerminator::If {
            cond: icond,
            then_block: itb,
            else_block: ieb,
        }) = &b1.terminator
        else {
            return None;
        };
        let &b1_idx = bidx.get(&b1.id.0)?;
        if bidx.get(&itb.0) != Some(&(b1_idx + 1)) || in_deg.get(&itb.0) != Some(&1) {
            return None;
        }
        let tb_blk = &blocks[b1_idx + 1];
        if tb_blk.label.is_some()
            || self
                .current_vec_hoist
                .as_ref()
                .is_some_and(|h| h.locals.values().any(|lp| lp.entry_blocks.contains(&itb.0)))
        {
            return None;
        }
        let Some(MirTerminator::Goto(join_bb)) = &tb_blk.terminator else {
            return None;
        };
        let span = if *ieb == *join_bb {
            2usize
        } else if bidx.get(&ieb.0) == Some(&(b1_idx + 2))
            && in_deg.get(&ieb.0) == Some(&1)
            && blocks[b1_idx + 2].label.is_none()
            && !self
                .current_vec_hoist
                .as_ref()
                .is_some_and(|h| h.locals.values().any(|lp| lp.entry_blocks.contains(&ieb.0)))
            && matches!(&blocks[b1_idx + 2].terminator, Some(MirTerminator::Goto(j2)) if j2 == join_bb)
        {
            3usize
        } else {
            return None;
        };

        let dummy_b1 = MirBlock {
            id: b1.id,
            label: None,
            stmts: b1.stmts.clone(),
            terminator: Some(MirTerminator::Goto(*itb)),
        };
        let (mut temps1, mut lives1) =
            self.eval_pure_diamond_arm(&dummy_b1, locals, used_after_join)?;
        let l1_ids: HashSet<LocalId> = lives1.iter().map(|(id, _)| *id).collect();
        if matches!(icond, MirValue::Local(cid) if l1_ids.contains(cid)) {
            return None;
        }
        let touches_l1 = |blk: &MirBlock| -> bool {
            blk.stmts.iter().any(|st| match &st.kind {
                MirStmtKind::Assign { dest, value } => {
                    l1_ids.contains(dest) || rvalue_reads_any(value, &l1_ids)
                }
                _ => false,
            })
        };
        if touches_l1(tb_blk) || (span == 3 && touches_l1(&blocks[b1_idx + 2])) {
            return None;
        }
        let (t_tb, l_tb) = self.eval_pure_diamond_arm(tb_blk, locals, used_after_join)?;
        let (t_eb, l_eb) = if span == 3 {
            // Ensure dead-temp writes in `tb_blk` and `eb_blk` are disjoint so chaining `t_tb` + `t_eb` never clobbers a temp.
            let tb_dead_defs: HashSet<LocalId> = tb_blk
                .stmts
                .iter()
                .filter_map(|st| match &st.kind {
                    MirStmtKind::Assign { dest, .. } if !used_after_join.contains(dest) => {
                        Some(*dest)
                    }
                    _ => None,
                })
                .collect();
            let eb_clobbers = blocks[b1_idx + 2].stmts.iter().any(|st| match &st.kind {
                MirStmtKind::Assign { dest, .. } => tb_dead_defs.contains(dest),
                _ => false,
            });
            if eb_clobbers {
                return None;
            }
            self.eval_pure_diamond_arm(&blocks[b1_idx + 2], locals, used_after_join)?
        } else {
            (Vec::new(), Vec::new())
        };

        let mut inner_ids: Vec<LocalId> = l_tb.iter().map(|x| x.0).collect();
        for &(eid, _) in &l_eb {
            if !inner_ids.contains(&eid) {
                inner_ids.push(eid);
            }
        }
        if inner_ids.is_empty() || lives1.len() + inner_ids.len() > 6 {
            return None;
        }
        let icond_c = self.value_to_c(icond, locals);
        let map_tb: HashMap<LocalId, String> = l_tb.into_iter().collect();
        let map_eb: HashMap<LocalId, String> = l_eb.into_iter().collect();
        temps1.extend(t_tb);
        temps1.extend(t_eb);
        for d_id in inner_ids {
            let dname = self.local_name(d_id, locals);
            let r_t = map_tb.get(&d_id).map(|s| s.as_str()).unwrap_or(&dname);
            let r_e = map_eb.get(&d_id).map(|s| s.as_str()).unwrap_or(&dname);
            lives1.push((d_id, format!("(({icond_c}) ? ({r_t}) : ({r_e}))")));
        }
        Some((*join_bb, span, temps1, lives1))
    }

    fn is_speculatable_rvalue(
        &self,
        rv: &MirRValue,
        locals: &[MirLocal],
        safe_op: Option<SafeOp>,
        safe_vec: bool,
    ) -> bool {
        match rv {
            MirRValue::Use(_) | MirRValue::Cast { .. } => true,
            MirRValue::UnaryOp { op, .. } => match op {
                UnaryOp::Not | UnaryOp::BitNot => true,
                UnaryOp::Neg => safe_op.is_some(),
            },
            MirRValue::BinaryOp { op, left, right } => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor => true,
                BinOp::Shl | BinOp::Shr => match right {
                    MirValue::Const(MirConst::Int(sh, _)) => (0..63).contains(sh),
                    _ => false,
                },
                BinOp::Add | BinOp::Sub | BinOp::Mul => {
                    // Float ops are IEEE non-trapping; integer ops require `safe_op`.
                    let is_float = matches!(
                        left,
                        MirValue::Local(id) if matches!(locals.get(id.0 as usize).map(|l| &l.ty), Some(MirType::Float(..)))
                    );
                    is_float || safe_op.is_some()
                }
                BinOp::Div | BinOp::Rem => safe_op.is_some(),
                _ => false,
            },
            MirRValue::IndexAccess { base, elem_ty, .. } => {
                safe_vec
                    && self.current_vec_hoist.as_ref().is_some_and(|h| {
                        h.param_for(base).is_some()
                            || h.local_for(base, self.current_block_id).is_some()
                    })
                    && super::vec_hoist::hoistable_elem(elem_ty)
            }
            _ => false,
        }
    }

    /// Try to emit a contiguous `If` diamond starting at block `bi` as branchless C ternary (`?:`),
    /// returning the next block index `next_bi` (`> bi`) to resume from when successful.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_emit_branchless_diamond(
        &mut self,
        bi: usize,
        blocks: &[MirBlock],
        bidx: &HashMap<u32, usize>,
        in_deg: &HashMap<u32, usize>,
        locals: &[MirLocal],
        loop_plan: &FnLoopPlan,
        has_any_drops: bool,
    ) -> Option<usize> {
        if self.opt_level < 3
            || has_any_drops
            || loop_plan.by_hdr.contains_key(&bi)
            || loop_plan.closing_at.contains_key(&bi)
        {
            return None;
        }
        let Some(MirTerminator::If {
            cond,
            then_block,
            else_block,
        }) = &blocks[bi].terminator
        else {
            return None;
        };
        if bidx.get(&then_block.0) != Some(&(bi + 1)) || in_deg.get(&then_block.0) != Some(&1) {
            return None;
        }
        if blocks[bi + 1].label.is_some()
            || self.current_vec_hoist.as_ref().is_some_and(|h| {
                h.locals
                    .values()
                    .any(|lp| lp.entry_blocks.contains(&then_block.0))
            })
        {
            return None;
        }

        // First check Shape 3b: conditional self-relaxation Vec store (`if (cand < cur) { dist[idx] = cand; }`)
        // immediately following an unconditional in-bounds read `cur = dist[idx]`!
        if bi > 0
            && bidx.get(&else_block.0) == Some(&(bi + 2))
            && !loop_plan.closing_at.contains_key(&(bi + 1))
        {
            if let Some(next_bi) = self.try_emit_self_relax_vec_store(
                bi,
                blocks,
                locals,
                cond,
                *then_block,
                *else_block,
            ) {
                return Some(next_bi);
            }
        }

        let arm_candidate_span = |start: usize| -> usize {
            match &blocks[start].terminator {
                Some(MirTerminator::Goto(_)) => 1,
                Some(MirTerminator::If {
                    then_block: itb,
                    else_block: ieb,
                    ..
                }) if bidx.get(&itb.0) == Some(&(start + 1)) => {
                    if let Some(MirTerminator::Goto(jt)) = &blocks[start + 1].terminator {
                        if ieb == jt {
                            2
                        } else if bidx.get(&ieb.0) == Some(&(start + 2))
                            && matches!(&blocks[start + 2].terminator, Some(MirTerminator::Goto(je)) if je == jt)
                        {
                            3
                        } else {
                            2
                        }
                    } else {
                        2
                    }
                }
                _ => 2,
            }
        };

        // Compute max contiguous span we might consume (up to 6 blocks) to check `used_after_join`.
        // Case 1: Single-arm `if (c1) { ... }` (`else_block == join_bb`).
        {
            // Optimistically test `then` arm (1..=3 blocks).
            let arm1_span = arm_candidate_span(bi + 1);
            if bi + 1 + arm1_span < blocks.len()
                && !(bi + 1..bi + 1 + arm1_span).any(|k| {
                    loop_plan.by_hdr.contains_key(&k) || loop_plan.closing_at.contains_key(&k)
                })
            {
                let cand_excl: Vec<usize> = (bi + 1..bi + 1 + arm1_span).collect();
                let used_after = collect_local_uses_outside_blocks(blocks, &cand_excl);
                if let Some((join1, span1, temps1, lives1)) = self.eval_vec_get_plus_pure_arm(
                    &blocks[bi + 1],
                    blocks,
                    bidx,
                    in_deg,
                    locals,
                    &used_after,
                ) {
                    let non_bool1 = lives1
                        .iter()
                        .all(|(id, _)| !matches!(locals[id.0 as usize].ty, MirType::Bool));
                    if span1 == arm1_span && !lives1.is_empty() && non_bool1 {
                        let after_then = bi + 1 + span1;
                        // Subcase A: `else_block == join1` and `join1 == blocks[after_then].id` (`if (c) { x = e1; }`).
                        let enters_loop_sub_a = loop_plan.by_hdr.contains_key(&after_then)
                            || blocks.get(after_then).is_some_and(|jb| {
                                jb.stmts.len() <= 2
                                    && matches!(
                                        &jb.terminator,
                                        Some(MirTerminator::Goto(t))
                                            if bidx
                                                .get(&t.0)
                                                .is_some_and(|ti| loop_plan.by_hdr.contains_key(ti))
                                    )
                            });
                        let is_const_into_loop_a = enters_loop_sub_a
                            && lives1.iter().any(|(_, e)| {
                                e.trim_end_matches("LL")
                                    .trim_end_matches("ULL")
                                    .parse::<i64>()
                                    .is_ok()
                            });
                        if *else_block == join1
                            && bidx.get(&join1.0) == Some(&after_then)
                            && lives1.len() == 1
                            && !is_const_into_loop_a
                        {
                            let cond_c = self.value_to_c(cond, locals);
                            for tl in temps1 {
                                self.write_indent();
                                writeln!(self.output, "{tl}").unwrap();
                            }
                            let (d_id, rhs_c) = &lives1[0];
                            let dname = self.local_name(*d_id, locals);
                            self.write_indent();
                            writeln!(self.output, "{dname} = ({cond_c}) ? ({rhs_c}) : {dname};")
                                .unwrap();
                            let jlabel = self.block_label(&join1, blocks);
                            self.write_indent();
                            writeln!(self.output, "goto {jlabel};").unwrap();
                            return Some(after_then);
                        }

                        // Subcase B: `else_block == blocks[after_then].id` (`in_deg == 1`).
                        if bidx.get(&else_block.0) == Some(&after_then)
                            && in_deg.get(&else_block.0) == Some(&1)
                            && blocks[after_then].label.is_none()
                        {
                            // B1: Full 2-way `if (c) { ... } else { ... }` ending at `join1`!
                            let arm2_span = arm_candidate_span(after_then);
                            if after_then + arm2_span < blocks.len()
                                && !(after_then..after_then + arm2_span).any(|k| {
                                    loop_plan.by_hdr.contains_key(&k)
                                        || loop_plan.closing_at.contains_key(&k)
                                })
                            {
                                let excl_both: Vec<usize> =
                                    (bi + 1..after_then + arm2_span).collect();
                                let used_both =
                                    collect_local_uses_outside_blocks(blocks, &excl_both);
                                if let (Some((j_a, sp_a, t_a, l_a)), Some((j_b, sp_b, t_b, l_b))) = (
                                    self.eval_vec_get_plus_pure_arm(
                                        &blocks[bi + 1],
                                        blocks,
                                        bidx,
                                        in_deg,
                                        locals,
                                        &used_both,
                                    ),
                                    self.eval_vec_get_plus_pure_arm(
                                        &blocks[after_then],
                                        blocks,
                                        bidx,
                                        in_deg,
                                        locals,
                                        &used_both,
                                    ),
                                ) {
                                    let join_idx = after_then + sp_b;
                                    let mut union_ids: Vec<LocalId> =
                                        l_a.iter().map(|x| x.0).collect();
                                    for &(bid, _) in &l_b {
                                        if !union_ids.contains(&bid) {
                                            union_ids.push(bid);
                                        }
                                    }
                                    let non_bool_both = union_ids.iter().all(|id| {
                                        !matches!(locals[id.0 as usize].ty, MirType::Bool)
                                    });
                                    // Preserve constant initializers entering a loop header (directly or
                                    // through a 1-2 stmt preheader like `k = 0; goto loop_hdr;`) so GCC
                                    // jump-threads constant `g` into the first iteration (`sar` vs `div`)!
                                    let enters_loop_hdr = |idx: usize| -> bool {
                                        if loop_plan.by_hdr.contains_key(&idx) {
                                            return true;
                                        }
                                        if let Some(jb) = blocks.get(idx) {
                                            if jb.stmts.len() <= 2 {
                                                if let Some(MirTerminator::Goto(t)) = &jb.terminator
                                                {
                                                    if let Some(&ti) = bidx.get(&t.0) {
                                                        return loop_plan.by_hdr.contains_key(&ti);
                                                    }
                                                }
                                            }
                                        }
                                        false
                                    };
                                    let is_int_lit = |expr: &str| -> bool {
                                        expr.trim_end_matches("LL")
                                            .trim_end_matches("ULL")
                                            .parse::<i64>()
                                            .is_ok()
                                    };
                                    let const_into_loop_hdr = enters_loop_hdr(join_idx)
                                        && l_a.iter().chain(l_b.iter()).any(|(_, e)| is_int_lit(e));
                                    if sp_a == arm1_span
                                        && sp_b == arm2_span
                                        && j_a == j_b
                                        && bidx.get(&j_a.0) == Some(&join_idx)
                                        && union_ids.len() == 1
                                        && non_bool_both
                                        && !const_into_loop_hdr
                                    {
                                        let cond_c = self.value_to_c(cond, locals);
                                        for tl in t_a.into_iter().chain(t_b.into_iter()) {
                                            self.write_indent();
                                            writeln!(self.output, "{tl}").unwrap();
                                        }
                                        let map_a: HashMap<LocalId, String> =
                                            l_a.into_iter().collect();
                                        let map_b: HashMap<LocalId, String> =
                                            l_b.into_iter().collect();
                                        let d_id = union_ids[0];
                                        let dname = self.local_name(d_id, locals);
                                        let r_then =
                                            map_a.get(&d_id).map(|s| s.as_str()).unwrap_or(&dname);
                                        let r_else =
                                            map_b.get(&d_id).map(|s| s.as_str()).unwrap_or(&dname);
                                        self.write_indent();
                                        writeln!(
                                            self.output,
                                            "{dname} = ({cond_c}) ? ({r_then}) : ({r_else});"
                                        )
                                        .unwrap();
                                        let jlabel = self.block_label(&j_a, blocks);
                                        self.write_indent();
                                        writeln!(self.output, "goto {jlabel};").unwrap();
                                        return Some(join_idx);
                                    }
                                }
                            }

                            // B2: `if (c1) { d = e1; } else if (c2) { d = e2; } [else { d = e3; }]`!
                            if let Some(MirTerminator::If {
                                cond: cond2,
                                then_block: tb2,
                                else_block: eb2,
                            }) = &blocks[after_then].terminator
                            {
                                let tb2_idx = after_then + 1;
                                if bidx.get(&tb2.0) == Some(&tb2_idx)
                                    && in_deg.get(&tb2.0) == Some(&1)
                                {
                                    let sp2 = if matches!(
                                        blocks[tb2_idx].terminator,
                                        Some(MirTerminator::Goto(_))
                                    ) {
                                        1usize
                                    } else {
                                        2usize
                                    };
                                    let after_tb2 = tb2_idx + sp2;
                                    // B2-no-else (`eb2 == join1` and `join1 == blocks[after_tb2].id`, e.g. `L06`!):
                                    if *eb2 == join1
                                        && after_tb2 < blocks.len()
                                        && bidx.get(&join1.0) == Some(&after_tb2)
                                        && !(bi + 1..after_tb2).any(|k| {
                                            loop_plan.by_hdr.contains_key(&k)
                                                || loop_plan.closing_at.contains_key(&k)
                                        })
                                    {
                                        let excl3: Vec<usize> = (bi + 1..after_tb2).collect();
                                        let used3 =
                                            collect_local_uses_outside_blocks(blocks, &excl3);
                                        let dummy_eb = MirBlock {
                                            id: blocks[after_then].id,
                                            label: None,
                                            stmts: blocks[after_then].stmts.clone(),
                                            terminator: Some(MirTerminator::Goto(*tb2)),
                                        };
                                        if let (
                                            Some((ja, spa, ta, la)),
                                            Some((teb, leb)),
                                            Some((jb, spb, tb_lines, lb)),
                                        ) = (
                                            self.eval_vec_get_plus_pure_arm(
                                                &blocks[bi + 1],
                                                blocks,
                                                bidx,
                                                in_deg,
                                                locals,
                                                &used3,
                                            ),
                                            self.eval_pure_diamond_arm(&dummy_eb, locals, &used3),
                                            self.eval_vec_get_plus_pure_arm(
                                                &blocks[tb2_idx],
                                                blocks,
                                                bidx,
                                                in_deg,
                                                locals,
                                                &used3,
                                            ),
                                        ) {
                                            let enters_loop_b2 = loop_plan
                                                .by_hdr
                                                .contains_key(&after_tb2)
                                                || blocks.get(after_tb2).is_some_and(|jb| {
                                                    jb.stmts.len() <= 2
                                                        && matches!(
                                                            &jb.terminator,
                                                            Some(MirTerminator::Goto(t))
                                                                if bidx
                                                                    .get(&t.0)
                                                                    .is_some_and(|ti| loop_plan.by_hdr.contains_key(ti))
                                                        )
                                                });
                                            let is_int_lit_b2 = |expr: &str| -> bool {
                                                expr.trim_end_matches("LL")
                                                    .trim_end_matches("ULL")
                                                    .parse::<i64>()
                                                    .is_ok()
                                            };
                                            let const_into_loop_b2 = enters_loop_b2
                                                && is_int_lit_b2(&la[0].1)
                                                && is_int_lit_b2(&lb[0].1);
                                            if spa == arm1_span
                                                && spb == sp2
                                                && ja == join1
                                                && jb == join1
                                                && leb.is_empty()
                                                && la.len() == 1
                                                && lb.len() == 1
                                                && la[0].0 == lb[0].0
                                                && !const_into_loop_b2
                                            {
                                                let c1_c = self.value_to_c(cond, locals);
                                                let c2_c = self.value_to_c(cond2, locals);
                                                for tl in ta
                                                    .into_iter()
                                                    .chain(teb.into_iter())
                                                    .chain(tb_lines.into_iter())
                                                {
                                                    self.write_indent();
                                                    writeln!(self.output, "{tl}").unwrap();
                                                }
                                                let dname = self.local_name(la[0].0, locals);
                                                let e1 = &la[0].1;
                                                let e2 = &lb[0].1;
                                                self.write_indent();
                                                writeln!(
                                                    self.output,
                                                    "{dname} = ({c1_c}) ? ({e1}) : (({c2_c}) ? ({e2}) : {dname});"
                                                )
                                                .unwrap();
                                                let jlabel = self.block_label(&join1, blocks);
                                                self.write_indent();
                                                writeln!(self.output, "goto {jlabel};").unwrap();
                                                return Some(after_tb2);
                                            }
                                        }
                                    }

                                    // B2-with-else (`eb2 == blocks[after_tb2].id`, `in_deg == 1`, single Goto(join1), e.g. `clamp_q16`!):
                                    if after_tb2 + 1 < blocks.len()
                                        && bidx.get(&eb2.0) == Some(&after_tb2)
                                        && in_deg.get(&eb2.0) == Some(&1)
                                        && bidx.get(&join1.0) == Some(&(after_tb2 + 1))
                                        && !(bi + 1..=after_tb2).any(|k| {
                                            loop_plan.by_hdr.contains_key(&k)
                                                || loop_plan.closing_at.contains_key(&k)
                                        })
                                    {
                                        let excl4: Vec<usize> = (bi + 1..=after_tb2).collect();
                                        let used4 =
                                            collect_local_uses_outside_blocks(blocks, &excl4);
                                        let dummy_eb = MirBlock {
                                            id: blocks[after_then].id,
                                            label: None,
                                            stmts: blocks[after_then].stmts.clone(),
                                            terminator: Some(MirTerminator::Goto(*tb2)),
                                        };
                                        if let (
                                            Some((ja, spa, ta, la)),
                                            Some((teb, leb)),
                                            Some((jb, spb, tb_lines, lb)),
                                            Some((jc, spc, tc_lines, lc)),
                                        ) = (
                                            self.eval_vec_get_plus_pure_arm(
                                                &blocks[bi + 1],
                                                blocks,
                                                bidx,
                                                in_deg,
                                                locals,
                                                &used4,
                                            ),
                                            self.eval_pure_diamond_arm(&dummy_eb, locals, &used4),
                                            self.eval_vec_get_plus_pure_arm(
                                                &blocks[tb2_idx],
                                                blocks,
                                                bidx,
                                                in_deg,
                                                locals,
                                                &used4,
                                            ),
                                            self.eval_vec_get_plus_pure_arm(
                                                &blocks[after_tb2],
                                                blocks,
                                                bidx,
                                                in_deg,
                                                locals,
                                                &used4,
                                            ),
                                        ) {
                                            let join_b2e = after_tb2 + 1;
                                            let enters_loop_b2e = loop_plan
                                                .by_hdr
                                                .contains_key(&join_b2e)
                                                || blocks.get(join_b2e).is_some_and(|jb| {
                                                    jb.stmts.len() <= 2
                                                        && matches!(
                                                            &jb.terminator,
                                                            Some(MirTerminator::Goto(t))
                                                                if bidx
                                                                    .get(&t.0)
                                                                    .is_some_and(|ti| loop_plan.by_hdr.contains_key(ti))
                                                        )
                                                });
                                            let is_int_lit_b2e = |expr: &str| -> bool {
                                                expr.trim_end_matches("LL")
                                                    .trim_end_matches("ULL")
                                                    .parse::<i64>()
                                                    .is_ok()
                                            };
                                            let const_into_loop_b2e = enters_loop_b2e
                                                && is_int_lit_b2e(&la[0].1)
                                                && is_int_lit_b2e(&lb[0].1)
                                                && is_int_lit_b2e(&lc[0].1);
                                            if spa == arm1_span
                                                && spb == sp2
                                                && spc == 1
                                                && ja == join1
                                                && jb == join1
                                                && jc == join1
                                                && leb.is_empty()
                                                && la.len() == 1
                                                && lb.len() == 1
                                                && lc.len() == 1
                                                && la[0].0 == lb[0].0
                                                && la[0].0 == lc[0].0
                                                && !const_into_loop_b2e
                                            {
                                                let c1_c = self.value_to_c(cond, locals);
                                                let c2_c = self.value_to_c(cond2, locals);
                                                for tl in ta
                                                    .into_iter()
                                                    .chain(teb.into_iter())
                                                    .chain(tb_lines.into_iter())
                                                    .chain(tc_lines.into_iter())
                                                {
                                                    self.write_indent();
                                                    writeln!(self.output, "{tl}").unwrap();
                                                }
                                                let dname = self.local_name(la[0].0, locals);
                                                let e1 = &la[0].1;
                                                let e2 = &lb[0].1;
                                                let e3 = &lc[0].1;
                                                self.write_indent();
                                                writeln!(
                                                    self.output,
                                                    "{dname} = ({c1_c}) ? ({e1}) : (({c2_c}) ? ({e2}) : ({e3}));"
                                                )
                                                .unwrap();
                                                let jlabel = self.block_label(&join1, blocks);
                                                self.write_indent();
                                                writeln!(self.output, "goto {jlabel};").unwrap();
                                                return Some(after_tb2 + 1);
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

        None
    }

    /// Recognize `cur = v[idx]; if (cond) { v[idx] = cand; }` on a hoisted local `Vec` `v`
    /// where both accesses are proven in-bounds and address the exact same element, lowering to
    /// `bl_lvp_V[(size_t)(idx)] = (cond) ? (cand) : (cur);`!
    fn try_emit_self_relax_vec_store(
        &mut self,
        bi: usize,
        blocks: &[MirBlock],
        locals: &[MirLocal],
        cond: &MirValue,
        then_block: BlockId,
        join_block: BlockId,
    ) -> Option<usize> {
        let store_blk = &blocks[bi + 1];
        // Check `store_blk` ends with `build_hvec_set_T(v_set, idx_set, cand_val) -> join_block`.
        let Some(MirTerminator::Call {
            func: set_fn,
            args: set_args,
            dest: None,
            target: Some(set_target),
            ..
        }) = &store_blk.terminator
        else {
            return None;
        };
        if *set_target != join_block
            || set_args.len() != 3
            || !self.current_safe_vec_calls.contains(&store_blk.id.0)
        {
            return None;
        }
        let set_cn = Self::callee_name(set_fn)?;
        let set_suffix = set_cn.strip_prefix("build_hvec_set_")?;

        // Locate the preceding in-bounds read `cur = v[idx]`:
        // Either (A) `blocks[bi]` itself has `Assign { dest: cur_id, value: IndexAccess { base, index } }`,
        // or (B) `blocks[bi - 1]` ended with `Call("build_hvec_get_*", [base, index]) -> blocks[bi]`.
        let mut found_get: Option<(LocalId, MirValue, MirValue, u32, usize, usize)> = None;
        for (si, st) in blocks[bi].stmts.iter().enumerate().rev() {
            if let MirStmtKind::Assign {
                dest,
                value: MirRValue::IndexAccess { base, index, .. },
            } = &st.kind
            {
                if self.current_safe_vec_stmts.contains(&(blocks[bi].id.0, si)) {
                    found_get = Some((
                        *dest,
                        base.clone(),
                        index.clone(),
                        blocks[bi].id.0,
                        bi,
                        si + 1,
                    ));
                    break;
                }
            }
        }
        if found_get.is_none() && bi > 0 {
            let prev_blk = &blocks[bi - 1];
            if let Some(MirTerminator::Call {
                func: get_fn,
                args: get_args,
                dest: Some(cur_id),
                target: Some(get_target),
                ..
            }) = &prev_blk.terminator
            {
                if *get_target == blocks[bi].id
                    && get_args.len() == 2
                    && self.current_safe_vec_calls.contains(&prev_blk.id.0)
                    && Self::callee_name(get_fn).and_then(|c| c.strip_prefix("build_hvec_get_"))
                        == Some(set_suffix)
                {
                    found_get = Some((
                        *cur_id,
                        get_args[0].clone(),
                        get_args[1].clone(),
                        prev_blk.id.0,
                        bi - 1,
                        0,
                    ));
                }
            }
        }
        let (cur_id, get_base, get_idx, get_bb_id, get_bi, after_get_si) = found_get?;

        // Both must resolve to the SAME `LocalVecPlan` in `current_vec_hoist`!
        let (root_id, sw_opt) = {
            let hoist = self.current_vec_hoist.as_ref()?;
            let lp_get = hoist.local_for(&get_base, get_bb_id)?;
            let lp_set = hoist.local_for(&set_args[0], store_blk.id.0)?;
            if lp_get.root != lp_set.root {
                return None;
            }
            (lp_get.root.0, lp_get.storage_width)
        };

        // Ensure statements in `blocks[bi]` after `cur = v[idx]` only do pure assignments and do not overwrite `cur_id`.
        let written_after_get: HashSet<LocalId> = blocks[bi].stmts[after_get_si..]
            .iter()
            .filter_map(|st| match &st.kind {
                MirStmtKind::Assign { dest, .. } => Some(*dest),
                _ => None,
            })
            .collect();
        if written_after_get.contains(&cur_id)
            || blocks[bi]
                .stmts
                .iter()
                .any(|st| !matches!(st.kind, MirStmtKind::Assign { .. } | MirStmtKind::Nop))
        {
            return None;
        }

        // Resolve copy chains (`_46 = _43`) and compare canonical index expressions!
        let resolve_idx_expr = |idx_val: &MirValue, search_bis: &[usize]| -> Option<MirRValue> {
            let mut cur_v = idx_val.clone();
            for _hop in 0..4 {
                let MirValue::Local(lid) = &cur_v else {
                    return Some(MirRValue::Use(cur_v));
                };
                let mut def_rv: Option<&MirRValue> = None;
                'outer: for &sbi in search_bis {
                    for st in blocks[sbi].stmts.iter().rev() {
                        if let MirStmtKind::Assign { dest, value } = &st.kind {
                            if dest == lid {
                                def_rv = Some(value);
                                break 'outer;
                            }
                        }
                    }
                }
                match def_rv {
                    Some(MirRValue::Use(next_v)) => {
                        cur_v = next_v.clone();
                    }
                    Some(other_rv) => return Some(other_rv.clone()),
                    None => return Some(MirRValue::Use(cur_v)),
                }
            }
            Some(MirRValue::Use(cur_v))
        };
        let get_search = if get_bi == bi {
            vec![bi]
        } else {
            vec![bi, get_bi]
        };
        let set_search = if get_bi == bi {
            vec![bi + 1, bi]
        } else {
            vec![bi + 1, bi, get_bi]
        };
        let get_idx_rv = resolve_idx_expr(&get_idx, &get_search)?;
        let set_idx_rv = resolve_idx_expr(&set_args[1], &set_search)?;
        if get_idx_rv != set_idx_rv || rvalue_reads_any(&set_idx_rv, &written_after_get) {
            return None;
        }

        // Ensure `store_blk` statements are pure dead-temp index/value computations only.
        let used_after = collect_local_uses_outside_blocks(blocks, &[bi + 1]);
        let dummy_store = MirBlock {
            id: then_block,
            label: None,
            stmts: store_blk.stmts.clone(),
            terminator: Some(MirTerminator::Goto(join_block)),
        };
        let (store_temps, store_lives) =
            self.eval_pure_diamond_arm(&dummy_store, locals, &used_after)?;
        if !store_lives.is_empty() {
            return None;
        }

        for tl in store_temps {
            self.write_indent();
            writeln!(self.output, "{tl}").unwrap();
        }
        let idx_c = self.value_to_c(&set_args[1], locals);
        let cand_c = self.value_to_c(&set_args[2], locals);
        let cur_c = self.local_name(cur_id, locals);
        let cond_c = self.value_to_c(cond, locals);
        let jlabel = self.block_label(&join_block, blocks);
        self.write_indent();
        if let Some(nw) = sw_opt {
            let sct = nw.c_type();
            writeln!(
                self.output,
                "bl_lvp_{root_id}[(size_t)({idx_c})] = ({sct})(({cond_c}) ? ({cand_c}) : ({cur_c}));"
            )
            .unwrap();
        } else {
            writeln!(
                self.output,
                "bl_lvp_{root_id}[(size_t)({idx_c})] = ({cond_c}) ? ({cand_c}) : ({cur_c});"
            )
            .unwrap();
        }
        self.write_indent();
        writeln!(self.output, "goto {jlabel};").unwrap();

        Some(bi + 2)
    }
}

fn rvalue_reads_any(rv: &MirRValue, set: &HashSet<LocalId>) -> bool {
    if set.is_empty() {
        return false;
    }
    let chk = |v: &MirValue| matches!(v, MirValue::Local(id) if set.contains(id));
    match rv {
        MirRValue::Use(v)
        | MirRValue::Repeat { value: v, .. }
        | MirRValue::Cast { value: v, .. } => chk(v),
        MirRValue::BinaryOp { left, right, .. } => chk(left) || chk(right),
        MirRValue::UnaryOp { operand, .. } => chk(operand),
        MirRValue::IndexAccess { base, index, .. } => chk(base) || chk(index),
        MirRValue::FieldAccess { base, .. } | MirRValue::VariantField { base, .. } => chk(base),
        MirRValue::Deref { ptr, .. } => chk(ptr),
        MirRValue::Aggregate { operands, .. } => operands.iter().any(chk),
        MirRValue::Ref { place, .. }
        | MirRValue::AddressOf { place, .. }
        | MirRValue::Discriminant(place)
        | MirRValue::Len(place) => {
            set.contains(&place.local)
                || place.projections.iter().any(|p| match p {
                    PlaceProjection::Index(ix) => set.contains(ix),
                    _ => false,
                })
        }
        _ => false,
    }
}

fn detect_canonical_for_loop(
    func: &MirFunction,
    blocks: &[MirBlock],
    hdr: usize,
    back_idx: usize,
    single_const: &HashMap<LocalId, Option<i128>>,
    safe_ops: &HashMap<(u32, usize), SafeOp>,
) -> Option<CanonicalForLoop> {
    let hdr_blk = &blocks[hdr];
    if hdr_blk.stmts.len() != 1 {
        return None;
    }
    let MirTerminator::If {
        cond: MirValue::Local(cond_id),
        ..
    } = hdr_blk.terminator.as_ref()?
    else {
        return None;
    };
    let MirStmtKind::Assign {
        dest,
        value:
            MirRValue::BinaryOp {
                op: op @ (BinOp::Lt | BinOp::Le),
                left: MirValue::Local(iv),
                right,
            },
    } = &hdr_blk.stmts[0].kind
    else {
        return None;
    };
    if dest != cond_id {
        return None;
    }
    if !matches!(
        func.locals.get(iv.0 as usize).map(|l| &l.ty),
        Some(MirType::Int(
            IntSize::I64 | IntSize::ISize | IntSize::I32,
            true
        ))
    ) {
        return None;
    }
    // `cond_id` must not be read anywhere outside `hdr`'s `If` terminator.
    let cond_set: HashSet<LocalId> = HashSet::from([*cond_id]);
    for (bi, b) in blocks.iter().enumerate() {
        for (si, st) in b.stmts.iter().enumerate() {
            if bi == hdr && si == 0 {
                continue;
            }
            let reads = match &st.kind {
                MirStmtKind::Assign { value, .. } | MirStmtKind::GlobalStore { value, .. } => {
                    rvalue_reads_any(value, &cond_set)
                }
                MirStmtKind::DerefAssign { ptr, value }
                | MirStmtKind::FieldDerefAssign { ptr, value, .. } => {
                    *ptr == *cond_id || rvalue_reads_any(value, &cond_set)
                }
                MirStmtKind::FieldAssign { base, value, .. } => {
                    *base == *cond_id || rvalue_reads_any(value, &cond_set)
                }
                MirStmtKind::IndexStore {
                    base, index, value, ..
                } => {
                    matches!(base, MirValue::Local(x) if *x == *cond_id)
                        || matches!(index, MirValue::Local(x) if *x == *cond_id)
                        || rvalue_reads_any(value, &cond_set)
                }
                _ => false,
            };
            if reads {
                return None;
            }
        }
        if bi != hdr {
            if let Some(term) = &b.terminator {
                let t_reads = match term {
                    MirTerminator::If { cond, .. } | MirTerminator::Assert { cond, .. } => {
                        matches!(cond, MirValue::Local(x) if *x == *cond_id)
                    }
                    MirTerminator::Switch { value, .. } | MirTerminator::Return(Some(value)) => {
                        matches!(value, MirValue::Local(x) if *x == *cond_id)
                    }
                    MirTerminator::Call { func: f, args, .. } => {
                        matches!(f, MirValue::Local(x) if *x == *cond_id)
                            || args
                                .iter()
                                .any(|a| matches!(a, MirValue::Local(x) if *x == *cond_id))
                    }
                    _ => false,
                };
                if t_reads {
                    return None;
                }
            }
        }
    }

    // Check `limit` is invariant in `hdr..=back_idx` and `iv` is NOT written outside latch tail.
    let back_blk = &blocks[back_idx];
    let n_st = back_blk.stmts.len();
    if n_st == 0 {
        return None;
    }
    let back_bb_id = back_blk.id.0;
    let mut skip_back_stmts: Vec<usize> = Vec::new();
    let mut step_val: Option<i128> = None;

    // Pattern B: last stmt is `iv = iv + C` (proven non-overflowing).
    if let MirStmtKind::Assign {
        dest: d,
        value:
            MirRValue::BinaryOp {
                op: BinOp::Add,
                left,
                right: r,
            },
    } = &back_blk.stmts[n_st - 1].kind
    {
        if *d == *iv && safe_ops.contains_key(&(back_bb_id, n_st - 1)) {
            let stp = match (left, r) {
                (MirValue::Local(l), MirValue::Const(MirConst::Int(c, _)))
                    if *l == *iv && *c >= 1 && *c <= (i32::MAX as i128) =>
                {
                    Some(*c)
                }
                (MirValue::Const(MirConst::Int(c, _)), MirValue::Local(rl))
                    if *rl == *iv && *c >= 1 && *c <= (i32::MAX as i128) =>
                {
                    Some(*c)
                }
                _ => None,
            };
            if let Some(c) = stp {
                step_val = Some(c);
                skip_back_stmts.push(n_st - 1);
            }
        }
    }

    // Pattern A: `[n_st - 2]: tmp = iv + C; [n_st - 1]: iv = tmp` (tmp single-use).
    if step_val.is_none() && n_st >= 2 {
        if let MirStmtKind::Assign {
            dest: d2,
            value: MirRValue::Use(MirValue::Local(tmp)),
        } = &back_blk.stmts[n_st - 1].kind
        {
            if *d2 == *iv {
                if let MirStmtKind::Assign {
                    dest: d1,
                    value:
                        MirRValue::BinaryOp {
                            op: BinOp::Add,
                            left,
                            right: r,
                        },
                } = &back_blk.stmts[n_st - 2].kind
                {
                    if d1 == tmp && safe_ops.contains_key(&(back_bb_id, n_st - 2)) {
                        let stp = match (left, r) {
                            (MirValue::Local(l), MirValue::Const(MirConst::Int(c, _)))
                                if *l == *iv && *c >= 1 && *c <= (i32::MAX as i128) =>
                            {
                                Some(*c)
                            }
                            (MirValue::Const(MirConst::Int(c, _)), MirValue::Local(rl))
                                if *rl == *iv && *c >= 1 && *c <= (i32::MAX as i128) =>
                            {
                                Some(*c)
                            }
                            _ => None,
                        };
                        if let Some(c) = stp {
                            // Verify `tmp` is NOT used anywhere else in `func`.
                            let tset = HashSet::from([*tmp]);
                            let mut other_use = false;
                            for (bi, b) in blocks.iter().enumerate() {
                                for (si, st) in b.stmts.iter().enumerate() {
                                    if bi == back_idx && (si == n_st - 1 || si == n_st - 2) {
                                        continue;
                                    }
                                    let r_hit = match &st.kind {
                                        MirStmtKind::Assign { value, .. }
                                        | MirStmtKind::GlobalStore { value, .. } => {
                                            rvalue_reads_any(value, &tset)
                                        }
                                        MirStmtKind::DerefAssign { ptr, value }
                                        | MirStmtKind::FieldDerefAssign { ptr, value, .. } => {
                                            *ptr == *tmp || rvalue_reads_any(value, &tset)
                                        }
                                        MirStmtKind::FieldAssign { base, value, .. } => {
                                            *base == *tmp || rvalue_reads_any(value, &tset)
                                        }
                                        MirStmtKind::IndexStore {
                                            base, index, value, ..
                                        } => {
                                            matches!(base, MirValue::Local(x) if *x == *tmp)
                                                || matches!(index, MirValue::Local(x) if *x == *tmp)
                                                || rvalue_reads_any(value, &tset)
                                        }
                                        _ => false,
                                    };
                                    if r_hit {
                                        other_use = true;
                                        break;
                                    }
                                }
                                if other_use {
                                    break;
                                }
                            }
                            if !other_use {
                                step_val = Some(c);
                                skip_back_stmts.push(n_st - 2);
                                skip_back_stmts.push(n_st - 1);
                            }
                        }
                    }
                }
            }
        }
    }
    // Pattern C: CSE-shared increment (`_56 = j + 1; ... _60 = _56; j = _60;` or `j = _56;`).
    // Keep `_56 = j + 1` in the body (since body uses `_56`), skip only `j = tmp` (and dead copy `_60 = _56`).
    if step_val.is_none() {
        if let MirStmtKind::Assign {
            dest: d_last,
            value: MirRValue::Use(MirValue::Local(mut cur_src)),
        } = &back_blk.stmts[n_st - 1].kind
        {
            if *d_last == *iv {
                let mut dead_copy_stmt: Option<usize> = None;
                let mut cur_bi = back_idx;
                let mut cur_si = n_st - 1;
                for _hop in 0..4 {
                    let mut found_def: Option<(usize, usize, &MirRValue)> = None;
                    'search_def: for bi in ((hdr + 1)..=cur_bi).rev() {
                        let end_si = if bi == cur_bi {
                            cur_si
                        } else {
                            blocks[bi].stmts.len()
                        };
                        for si in (0..end_si).rev() {
                            if let MirStmtKind::Assign { dest, value } = &blocks[bi].stmts[si].kind
                            {
                                if *dest == cur_src {
                                    found_def = Some((bi, si, value));
                                    break 'search_def;
                                }
                            }
                        }
                    }
                    let Some((dbi, dsi, dval)) = found_def else {
                        break;
                    };
                    match dval {
                        MirRValue::Use(MirValue::Local(prev_src)) => {
                            if dbi == back_idx && dsi + 1 == cur_si && dead_copy_stmt.is_none() {
                                // Check `cur_src` is not used outside `(back_idx, dsi)` and `(back_idx, n_st - 1)`.
                                let tset = HashSet::from([cur_src]);
                                let used_elsewhere = blocks.iter().enumerate().any(|(bi, b)| {
                                    b.stmts.iter().enumerate().any(|(si, st)| {
                                        if bi == back_idx && (si == dsi || si == n_st - 1) {
                                            return false;
                                        }
                                        match &st.kind {
                                            MirStmtKind::Assign { value, .. }
                                            | MirStmtKind::GlobalStore { value, .. } => {
                                                rvalue_reads_any(value, &tset)
                                            }
                                            MirStmtKind::DerefAssign { ptr, value }
                                            | MirStmtKind::FieldDerefAssign { ptr, value, .. } => {
                                                *ptr == cur_src || rvalue_reads_any(value, &tset)
                                            }
                                            MirStmtKind::FieldAssign { base, value, .. } => {
                                                *base == cur_src || rvalue_reads_any(value, &tset)
                                            }
                                            MirStmtKind::IndexStore {
                                                base, index, value, ..
                                            } => {
                                                matches!(base, MirValue::Local(x) if *x == cur_src)
                                                    || matches!(index, MirValue::Local(x) if *x == cur_src)
                                                    || rvalue_reads_any(value, &tset)
                                            }
                                            _ => false,
                                        }
                                    })
                                });
                                if !used_elsewhere {
                                    dead_copy_stmt = Some(dsi);
                                }
                            }
                            cur_src = *prev_src;
                            cur_bi = dbi;
                            cur_si = dsi;
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::Add,
                            left,
                            right: r,
                        } if safe_ops.contains_key(&(blocks[dbi].id.0, dsi)) => {
                            let stp = match (left, r) {
                                (MirValue::Local(l), MirValue::Const(MirConst::Int(c, _)))
                                    if *l == *iv && *c >= 1 && *c <= (i32::MAX as i128) =>
                                {
                                    Some(*c)
                                }
                                (MirValue::Const(MirConst::Int(c, _)), MirValue::Local(rl))
                                    if *rl == *iv && *c >= 1 && *c <= (i32::MAX as i128) =>
                                {
                                    Some(*c)
                                }
                                _ => None,
                            };
                            if let Some(c) = stp {
                                step_val = Some(c);
                                if let Some(dcs) = dead_copy_stmt {
                                    skip_back_stmts.push(dcs);
                                }
                                skip_back_stmts.push(n_st - 1);
                            }
                            break;
                        }
                        _ => break,
                    }
                }
            }
        }
    }
    let step = step_val?;

    let lim_local = match right {
        MirValue::Local(l) => Some(*l),
        MirValue::Const(MirConst::Int(..)) => None,
        _ => return None,
    };
    if lim_local == Some(*iv) {
        return None;
    }

    // Verify neither `iv` (except `skip_back_stmts`) nor `lim_local` is written or address-taken in `hdr..=back_idx`.
    for bi in hdr..=back_idx {
        for (si, st) in blocks[bi].stmts.iter().enumerate() {
            if bi == back_idx && skip_back_stmts.contains(&si) {
                continue;
            }
            match &st.kind {
                MirStmtKind::Assign { dest: d, value } => {
                    if *d == *iv || lim_local == Some(*d) {
                        return None;
                    }
                    if let MirRValue::Ref { place, .. } | MirRValue::AddressOf { place, .. } = value
                    {
                        if place.local == *iv || lim_local == Some(place.local) {
                            return None;
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
            if *d == *iv || lim_local == Some(*d) {
                return None;
            }
        }
    }

    let limit_const = match right {
        MirValue::Const(MirConst::Int(c, _)) => Some(*c),
        MirValue::Local(l) => single_const.get(l).copied().flatten(),
        _ => None,
    }
    .filter(|&c| c >= (i64::MIN as i128) && c <= (i64::MAX as i128));

    Some(CanonicalForLoop {
        iv: *iv,
        op: *op,
        limit: right.clone(),
        limit_const,
        step,
        skip_hdr_stmt: 0,
        skip_back_stmts,
    })
}

#[allow(clippy::too_many_arguments)]
fn detect_unroll_jam_fma4(
    func: &MirFunction,
    blocks: &[MirBlock],
    outer_hdr: usize,
    plan: &FnLoopPlan,
    hoist: Option<&VecHoist>,
    safe_vec_stmts: &HashSet<(u32, usize)>,
    safe_vec_calls: &HashSet<u32>,
    safe_ops: &HashMap<(u32, usize), SafeOp>,
) -> Option<UnrollJamFma4> {
    let hoist = hoist?;
    let outer = plan.by_hdr.get(&outer_hdr)?;
    let outer_cf = outer.for_loop.as_ref()?;
    if outer_cf.op != BinOp::Lt || outer_cf.step != 1 {
        return None;
    }
    if !matches!(
        func.locals.get(outer_cf.iv.0 as usize).map(|l| &l.ty),
        Some(MirType::Int(IntSize::I64 | IntSize::ISize, true))
    ) {
        return None;
    }
    let pre_bi = outer_hdr + 1;
    let inner_hdr = outer_hdr + 2;
    let inner = plan.by_hdr.get(&inner_hdr)?;
    let inner_cf = inner.for_loop.as_ref()?;
    if !inner.ivdep || inner_cf.op != BinOp::Lt || inner_cf.step != 1 {
        return None;
    }
    if !matches!(
        func.locals.get(inner_cf.iv.0 as usize).map(|l| &l.ty),
        Some(MirType::Int(IntSize::I64 | IntSize::ISize, true))
    ) {
        return None;
    }
    let inner_back = inner.back_idx;
    if outer.back_idx != inner_back + 1 {
        return None;
    }
    if inner_back <= inner_hdr || inner_back > inner_hdr + 5 {
        return None;
    }
    // `outer.back_idx` must ONLY contain the skipped `k += 1` (and inert lifetime/nop) statements.
    if blocks[outer.back_idx]
        .stmts
        .iter()
        .enumerate()
        .any(|(si, st)| {
            !outer_cf.skip_back_stmts.contains(&si)
                && !matches!(
                    st.kind,
                    MirStmtKind::StorageLive(_) | MirStmtKind::StorageDead(_) | MirStmtKind::Nop
                )
        })
    {
        return None;
    }
    if !matches!(
        blocks[pre_bi].terminator,
        Some(MirTerminator::Goto(t)) if t.0 == blocks[inner_hdr].id.0
    ) {
        return None;
    }

    // Collect locals written in outer body `pre_bi..=inner_back`.
    let mut written_in_outer: HashSet<LocalId> = HashSet::new();
    written_in_outer.insert(outer_cf.iv);
    written_in_outer.insert(inner_cf.iv);
    for bi in pre_bi..=inner_back {
        for st in &blocks[bi].stmts {
            if let MirStmtKind::Assign { dest, .. } = &st.kind {
                written_in_outer.insert(*dest);
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
            written_in_outer.insert(*d);
        }
    }
    let is_outer_inv = |v: &MirValue| -> bool {
        match v {
            MirValue::Const(_) => true,
            MirValue::Local(id) => !written_in_outer.contains(id),
            _ => false,
        }
    };

    // Parse `pre_bi`: expect `j = 0`, `row_b = k * stride_b` (safe), and `scalar_k = [alpha *] a[row_a + k]` (safe).
    let pre_bb_id = blocks[pre_bi].id.0;
    let k_iv = outer_cf.iv;
    let j_iv = inner_cf.iv;
    let mut copy_map: HashMap<LocalId, LocalId> = HashMap::new();
    let mut row_a_plus_k: HashMap<LocalId, LocalId> = HashMap::new(); // tmp -> row_a
    let mut a_read: HashMap<LocalId, (LocalId, LocalId)> = HashMap::new(); // tmp -> (a_param, row_a)
    let mut scalar_def: HashMap<LocalId, (LocalId, LocalId, Option<MirValue>)> = HashMap::new(); // tmp -> (a_param, row_a, alpha)
    let mut k_mul_stride: HashMap<LocalId, MirValue> = HashMap::new(); // tmp -> stride_b
    let mut j_init_zero = false;
    let resolve = |id: LocalId, cm: &HashMap<LocalId, LocalId>| -> LocalId {
        let mut cur = id;
        for _ in 0..8 {
            if let Some(&nxt) = cm.get(&cur) {
                if nxt != cur {
                    cur = nxt;
                    continue;
                }
            }
            break;
        }
        cur
    };

    for (si, st) in blocks[pre_bi].stmts.iter().enumerate() {
        if matches!(
            st.kind,
            MirStmtKind::StorageLive(_) | MirStmtKind::StorageDead(_) | MirStmtKind::Nop
        ) {
            continue;
        }
        let MirStmtKind::Assign { dest, value } = &st.kind else {
            return None;
        };
        match value {
            MirRValue::Deref {
                ptr: MirValue::Local(p),
                ..
            } if hoist.elems.contains_key(p) => {}
            MirRValue::Use(MirValue::Const(MirConst::Int(0, _))) if *dest == j_iv => {
                j_init_zero = true;
            }
            MirRValue::Use(MirValue::Local(s)) => {
                let sr = resolve(*s, &copy_map);
                copy_map.insert(*dest, sr);
                if let Some(sd) = scalar_def.get(&sr).cloned() {
                    scalar_def.insert(*dest, sd);
                }
                if let Some(st_b) = k_mul_stride.get(&sr).cloned() {
                    k_mul_stride.insert(*dest, st_b);
                }
            }
            MirRValue::BinaryOp {
                op: BinOp::Add,
                left,
                right,
            } => {
                if !safe_ops.contains_key(&(pre_bb_id, si)) {
                    return None;
                }
                match (left, right) {
                    (MirValue::Local(r), MirValue::Local(k))
                        if *k == k_iv && !written_in_outer.contains(r) =>
                    {
                        row_a_plus_k.insert(*dest, *r);
                    }
                    (MirValue::Local(k), MirValue::Local(r))
                        if *k == k_iv && !written_in_outer.contains(r) =>
                    {
                        row_a_plus_k.insert(*dest, *r);
                    }
                    _ => return None,
                }
            }
            MirRValue::BinaryOp {
                op: BinOp::Mul,
                left,
                right,
            } => {
                let dest_ty = func.locals.get(dest.0 as usize).map(|l| &l.ty);
                if matches!(dest_ty, Some(MirType::Float(FloatSize::F64))) {
                    let hit = match (left, right) {
                        (a_v, MirValue::Local(r)) if is_outer_inv(a_v) => a_read
                            .get(&resolve(*r, &copy_map))
                            .map(|&(ap, ra)| (ap, ra, a_v.clone())),
                        (MirValue::Local(l), a_v) if is_outer_inv(a_v) => a_read
                            .get(&resolve(*l, &copy_map))
                            .map(|&(ap, ra)| (ap, ra, a_v.clone())),
                        _ => None,
                    };
                    let (ap, ra, alp) = hit?;
                    scalar_def.insert(*dest, (ap, ra, Some(alp)));
                } else {
                    if !safe_ops.contains_key(&(pre_bb_id, si)) {
                        return None;
                    }
                    match (left, right) {
                        (MirValue::Local(k), sb) if *k == k_iv && is_outer_inv(sb) => {
                            k_mul_stride.insert(*dest, sb.clone());
                        }
                        (sb, MirValue::Local(k)) if *k == k_iv && is_outer_inv(sb) => {
                            k_mul_stride.insert(*dest, sb.clone());
                        }
                        _ => return None,
                    }
                }
            }
            MirRValue::IndexAccess {
                base,
                index: MirValue::Local(ix),
                elem_ty: MirType::Float(FloatSize::F64),
            } => {
                if !safe_vec_stmts.contains(&(pre_bb_id, si)) {
                    return None;
                }
                let ap = hoist.param_for(base)?;
                let ra = *row_a_plus_k.get(&resolve(*ix, &copy_map))?;
                a_read.insert(*dest, (ap, ra));
                scalar_def.insert(*dest, (ap, ra, None));
            }
            _ => return None,
        }
    }
    if !j_init_zero {
        return None;
    }

    // Parse inner loop body `inner_hdr + 1 ..= inner_back`:
    // expect `c_val = out[row_c + j]`, `b_val = b[row_b + j]`, `next_c = fma(s, b_val, c_val)` (or `c_val + s * b_val`), `out[row_c + j] = next_c`.
    let mut inner_copy: HashMap<LocalId, LocalId> = HashMap::new();
    let mut inv_plus_j: HashMap<LocalId, LocalId> = HashMap::new(); // tmp -> row_local
    let mut vec_load: HashMap<LocalId, (LocalId, LocalId)> = HashMap::new(); // tmp -> (param, row_local)
    let mut mul_res: HashMap<LocalId, (LocalId, LocalId, Option<MirValue>, LocalId, LocalId)> =
        HashMap::new(); // tmp -> (a_param, row_a, alpha, b_param, row_b_local)
    let mut fma_res: HashMap<
        LocalId,
        (
            LocalId,
            LocalId,
            Option<MirValue>,
            LocalId,
            LocalId,
            LocalId,
            LocalId,
            bool,
        ),
    > = HashMap::new(); // tmp -> (a_p, row_a, alpha, b_p, row_b_loc, out_p, row_c_loc, use_fma)
    let mut store_hit: Option<(LocalId, LocalId, LocalId)> = None; // (out_param, row_c_loc, rhs_local)

    for bi in (inner_hdr + 1)..=inner_back {
        let bb_id = blocks[bi].id.0;
        for (si, st) in blocks[bi].stmts.iter().enumerate() {
            if bi == inner_back && inner_cf.skip_back_stmts.contains(&si) {
                continue;
            }
            match &st.kind {
                MirStmtKind::Assign { dest, value } => match value {
                    MirRValue::Deref {
                        ptr: MirValue::Local(p),
                        ..
                    } if hoist.elems.contains_key(p) => {}
                    MirRValue::Use(MirValue::Local(s)) => {
                        let sr = resolve(*s, &inner_copy);
                        inner_copy.insert(*dest, sr);
                        if let Some(&ipj) = inv_plus_j.get(&sr) {
                            inv_plus_j.insert(*dest, ipj);
                        }
                        if let Some(&vl) = vec_load.get(&sr) {
                            vec_load.insert(*dest, vl);
                        }
                        if let Some(fr) = fma_res.get(&sr).cloned() {
                            fma_res.insert(*dest, fr);
                        }
                    }
                    MirRValue::BinaryOp {
                        op: BinOp::Add,
                        left,
                        right,
                    } => {
                        let dest_ty = func.locals.get(dest.0 as usize).map(|l| &l.ty);
                        if matches!(dest_ty, Some(MirType::Float(FloatSize::F64))) {
                            let (MirValue::Local(l), MirValue::Local(r)) = (left, right) else {
                                return None;
                            };
                            let lr = resolve(*l, &inner_copy);
                            let rr = resolve(*r, &inner_copy);
                            if let (Some((ap, ra, alp, bp, rb)), Some((op, rc))) =
                                (mul_res.get(&lr).cloned(), vec_load.get(&rr).copied())
                            {
                                fma_res.insert(*dest, (ap, ra, alp, bp, rb, op, rc, false));
                            } else if let (Some((op, rc)), Some((ap, ra, alp, bp, rb))) =
                                (vec_load.get(&lr).copied(), mul_res.get(&rr).cloned())
                            {
                                fma_res.insert(*dest, (ap, ra, alp, bp, rb, op, rc, false));
                            } else {
                                return None;
                            }
                        } else {
                            if !safe_ops.contains_key(&(bb_id, si)) {
                                return None;
                            }
                            match (left, right) {
                                (MirValue::Local(row), MirValue::Local(jv)) if *jv == j_iv => {
                                    inv_plus_j.insert(*dest, *row);
                                }
                                (MirValue::Local(jv), MirValue::Local(row)) if *jv == j_iv => {
                                    inv_plus_j.insert(*dest, *row);
                                }
                                _ => return None,
                            }
                        }
                    }
                    MirRValue::BinaryOp {
                        op: BinOp::Mul,
                        left: MirValue::Local(l),
                        right: MirValue::Local(r),
                    } if matches!(
                        func.locals.get(dest.0 as usize).map(|loc| &loc.ty),
                        Some(MirType::Float(FloatSize::F64))
                    ) =>
                    {
                        let lr = resolve(*l, &inner_copy);
                        let rr = resolve(*r, &inner_copy);
                        if let (Some((ap, ra, alp)), Some((bp, rb))) =
                            (scalar_def.get(&lr).cloned(), vec_load.get(&rr).copied())
                        {
                            mul_res.insert(*dest, (ap, ra, alp, bp, rb));
                        } else if let (Some((bp, rb)), Some((ap, ra, alp))) =
                            (vec_load.get(&lr).copied(), scalar_def.get(&rr).cloned())
                        {
                            mul_res.insert(*dest, (ap, ra, alp, bp, rb));
                        } else {
                            return None;
                        }
                    }
                    MirRValue::IndexAccess {
                        base,
                        index: MirValue::Local(ix),
                        elem_ty: MirType::Float(FloatSize::F64),
                    } => {
                        if !safe_vec_stmts.contains(&(bb_id, si)) {
                            return None;
                        }
                        let vp = hoist.param_for(base)?;
                        let row = *inv_plus_j.get(&resolve(*ix, &inner_copy))?;
                        vec_load.insert(*dest, (vp, row));
                    }
                    _ => return None,
                },
                MirStmtKind::IndexStore {
                    base,
                    index: MirValue::Local(ix),
                    elem_ty: MirType::Float(FloatSize::F64),
                    value: MirRValue::Use(MirValue::Local(rhs)),
                } => {
                    if !safe_vec_stmts.contains(&(bb_id, si)) || store_hit.is_some() {
                        return None;
                    }
                    let op = hoist.param_for(base)?;
                    let rc = *inv_plus_j.get(&resolve(*ix, &inner_copy))?;
                    store_hit = Some((op, rc, resolve(*rhs, &inner_copy)));
                }
                MirStmtKind::StorageLive(_) | MirStmtKind::StorageDead(_) | MirStmtKind::Nop => {}
                _ => return None,
            }
        }
        if bi < inner_back {
            match &blocks[bi].terminator {
                Some(MirTerminator::Goto(t)) if t.0 == blocks[bi + 1].id.0 => {}
                Some(MirTerminator::Call {
                    func: callee,
                    args,
                    dest: Some(d),
                    target: Some(t),
                    ..
                }) if t.0 == blocks[bi + 1].id.0
                    && CBackend::callee_name(callee) == Some("fma")
                    && args.len() == 3 =>
                {
                    let (MirValue::Local(a0), MirValue::Local(a1), MirValue::Local(a2)) =
                        (&args[0], &args[1], &args[2])
                    else {
                        return None;
                    };
                    let r0 = resolve(*a0, &inner_copy);
                    let r1 = resolve(*a1, &inner_copy);
                    let r2 = resolve(*a2, &inner_copy);
                    let (op, rc) = *vec_load.get(&r2)?;
                    if let (Some((ap, ra, alp)), Some((bp, rb))) =
                        (scalar_def.get(&r0).cloned(), vec_load.get(&r1).copied())
                    {
                        fma_res.insert(*d, (ap, ra, alp, bp, rb, op, rc, true));
                    } else if let (Some((bp, rb)), Some((ap, ra, alp))) =
                        (vec_load.get(&r0).copied(), scalar_def.get(&r1).cloned())
                    {
                        fma_res.insert(*d, (ap, ra, alp, bp, rb, op, rc, true));
                    } else {
                        return None;
                    }
                }
                Some(MirTerminator::Call {
                    func: callee,
                    args,
                    target: Some(t),
                    ..
                }) if t.0 == blocks[bi + 1].id.0
                    && CBackend::callee_name(callee) == Some("build_hvec_set_f64")
                    && args.len() == 3 =>
                {
                    if !safe_vec_calls.contains(&bb_id) || store_hit.is_some() {
                        return None;
                    }
                    let op = hoist.param_for(&args[0])?;
                    let MirValue::Local(ix) = &args[1] else {
                        return None;
                    };
                    let MirValue::Local(rhs) = &args[2] else {
                        return None;
                    };
                    let rc = *inv_plus_j.get(&resolve(*ix, &inner_copy))?;
                    store_hit = Some((op, rc, resolve(*rhs, &inner_copy)));
                }
                _ => return None,
            }
        }
    }

    let (out_param, row_c, rhs_id) = store_hit?;
    let (a_param, row_a, alpha, b_param, row_b_loc, fma_out_p, fma_row_c, use_fma) =
        fma_res.get(&rhs_id)?.clone();
    if fma_out_p != out_param || fma_row_c != row_c {
        return None;
    }
    if written_in_outer.contains(&row_c) || written_in_outer.contains(&row_a) {
        return None;
    }
    if !hoist.restrict_params.contains(&out_param) || out_param == b_param || out_param == a_param {
        return None;
    }
    let stride_b = k_mul_stride.get(&row_b_loc)?.clone();
    // Ensure no local written inside `pre_bi..=inner_back` (other than `j_iv` / dead temps) escapes after `outer.back_idx`.
    let excl: Vec<usize> = (outer_hdr..=outer.back_idx).collect();
    let used_outside = collect_local_uses_outside_blocks(blocks, &excl);
    for &w in &written_in_outer {
        if w != k_iv && w != j_iv && used_outside.contains(&w) {
            return None;
        }
    }

    Some(UnrollJamFma4 {
        k_iv,
        k_limit: outer_cf.limit.clone(),
        j_iv,
        j_limit: inner_cf.limit.clone(),
        out_param,
        b_param,
        a_param,
        row_c,
        row_a,
        stride_b,
        alpha,
        use_fma,
    })
}

#[allow(clippy::too_many_arguments)]
fn detect_loop_version_plan(
    func: &MirFunction,
    blocks: &[MirBlock],
    preds: &[Vec<usize>],
    hdr: usize,
    back_idx: usize,
    for_loop: Option<&CanonicalForLoop>,
    hoist: Option<&VecHoist>,
    safe_vec_stmts: &HashSet<(u32, usize)>,
    safe_vec_calls: &HashSet<u32>,
    safe_ops: &HashMap<(u32, usize), SafeOp>,
) -> Option<LoopVersionPlan> {
    let hoist = hoist?;
    if back_idx <= hdr || back_idx > hdr + 4 {
        return None;
    }
    // Verify `(hdr + 1)..=back_idx` is a single straight-line branchless chain with only
    // `Goto(next)` or hoisted `build_hvec_get_*`/`build_hvec_set_*` call terminators.
    for bi in (hdr + 1)..=back_idx {
        let bb_id = blocks[bi].id.0;
        if bi > hdr + 1 && preds[bi].as_slice() != [bi - 1] {
            return None;
        }
        if bi < back_idx {
            let term_ok = match &blocks[bi].terminator {
                Some(MirTerminator::Goto(t)) => t.0 == blocks[bi + 1].id.0,
                Some(MirTerminator::Call {
                    func: callee,
                    args,
                    target: Some(t),
                    ..
                }) if t.0 == blocks[bi + 1].id.0 => {
                    let is_hvec = CBackend::callee_name(callee).is_some_and(|cn| {
                        (cn.starts_with("build_hvec_set_") && args.len() == 3)
                            || (cn.starts_with("build_hvec_get_") && args.len() == 2)
                    });
                    is_hvec
                        && (hoist.param_for(&args[0]).is_some()
                            || hoist.local_for(&args[0], bb_id).is_some())
                }
                _ => false,
            };
            if !term_ok {
                return None;
            }
        }
        for st in &blocks[bi].stmts {
            if matches!(
                st.kind,
                MirStmtKind::DerefAssign { .. }
                    | MirStmtKind::FieldDerefAssign { .. }
                    | MirStmtKind::GlobalStore { .. }
            ) {
                return None;
            }
        }
    }
    let is_int64 = |id: LocalId| {
        matches!(
            func.locals.get(id.0 as usize).map(|l| &l.ty),
            Some(MirType::Int(IntSize::I64 | IntSize::ISize, true))
        )
    };
    let mut written: HashSet<LocalId> = HashSet::new();
    for bi in (hdr + 1)..=back_idx {
        for st in &blocks[bi].stmts {
            if let MirStmtKind::Assign { dest, .. } = &st.kind {
                written.insert(*dest);
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
            written.insert(*d);
        }
    }

    let mut guards: Vec<LoopGuardTerm> = Vec::new();
    let mut fast_safe_vec_stmts: HashSet<(u32, usize)> = HashSet::new();
    let mut fast_safe_vec_calls: HashSet<u32> = HashSet::new();
    let mut fast_safe_ops: HashMap<(u32, usize), SafeOp> = HashMap::new();
    let mut add_guard = |g: LoopGuardTerm| {
        if !guards.contains(&g) {
            guards.push(g);
        }
    };

    // Helper: extract `(base, index)` from a hoisted `build_hvec_get_*` or `build_hvec_set_*` terminator.
    let call_vec_access = |bi: usize| -> Option<(&MirValue, &MirValue)> {
        if let Some(MirTerminator::Call {
            func: callee, args, ..
        }) = &blocks[bi].terminator
        {
            if CBackend::callee_name(callee).is_some_and(|cn| {
                (cn.starts_with("build_hvec_set_") && args.len() == 3)
                    || (cn.starts_with("build_hvec_get_") && args.len() == 2)
            }) {
                return Some((&args[0], &args[1]));
            }
        }
        None
    };

    // Form A: Canonical counted loop `iv < limit`, step == 1.
    if let Some(cf) = for_loop.filter(|cf| cf.op == BinOp::Lt && cf.step == 1 && is_int64(cf.iv)) {
        let iv = cf.iv;
        let limit = &cf.limit;
        // Classify affine index expressions computed across `(hdr + 1)..=back_idx`.
        #[derive(Clone)]
        enum DynIdx {
            Iv,
            IvPlusConst(i64),
            RowPlusIv(LocalId),
            Const(i64),
        }
        let mut idx_map: HashMap<LocalId, DynIdx> = HashMap::new();
        idx_map.insert(iv, DynIdx::Iv);
        for bi in (hdr + 1)..=back_idx {
            let bb_id = blocks[bi].id.0;
            for (si, st) in blocks[bi].stmts.iter().enumerate() {
                if bi == back_idx && cf.skip_back_stmts.contains(&si) {
                    continue;
                }
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if *dest == iv {
                        continue;
                    }
                    match value {
                        MirRValue::Use(MirValue::Local(s)) => {
                            if let Some(di) = idx_map.get(s).cloned() {
                                idx_map.insert(*dest, di);
                            }
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::Add,
                            left,
                            right,
                        } => {
                            let safe_here = safe_ops.contains_key(&(bb_id, si));
                            match (left, right) {
                                (MirValue::Local(l), MirValue::Const(MirConst::Int(c, _)))
                                    if *l == iv && *c >= 1 && *c <= 1024 && safe_here =>
                                {
                                    idx_map.insert(*dest, DynIdx::IvPlusConst(*c as i64));
                                }
                                (MirValue::Const(MirConst::Int(c, _)), MirValue::Local(r))
                                    if *r == iv && *c >= 1 && *c <= 1024 && safe_here =>
                                {
                                    idx_map.insert(*dest, DynIdx::IvPlusConst(*c as i64));
                                }
                                (MirValue::Local(row), MirValue::Local(r))
                                    if *r == iv
                                        && !written.contains(row)
                                        && is_int64(*row)
                                        && safe_here =>
                                {
                                    idx_map.insert(*dest, DynIdx::RowPlusIv(*row));
                                }
                                (MirValue::Local(l), MirValue::Local(row))
                                    if *l == iv
                                        && !written.contains(row)
                                        && is_int64(*row)
                                        && safe_here =>
                                {
                                    idx_map.insert(*dest, DynIdx::RowPlusIv(*row));
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let classify = |v: &MirValue| -> Option<DynIdx> {
            match v {
                MirValue::Local(id) => idx_map.get(id).cloned(),
                MirValue::Const(MirConst::Int(c, _)) if *c >= 0 && *c <= (i32::MAX as i128) => {
                    Some(DynIdx::Const(*c as i64))
                }
                _ => None,
            }
        };
        let mut try_guard_counted = |base: &MirValue, index: &MirValue| -> bool {
            let Some(p) = hoist.param_for(base) else {
                return false;
            };
            let Some(di) = classify(index) else {
                return false;
            };
            match di {
                DynIdx::Iv => {
                    add_guard(LoopGuardTerm::NonNeg(iv));
                    add_guard(LoopGuardTerm::LimitLeLen {
                        limit: limit.clone(),
                        param: p,
                    });
                }
                DynIdx::IvPlusConst(c) => {
                    add_guard(LoopGuardTerm::NonNeg(iv));
                    add_guard(LoopGuardTerm::LimitPlusConstLeLen {
                        limit: limit.clone(),
                        offset: c,
                        param: p,
                    });
                }
                DynIdx::RowPlusIv(row) => {
                    add_guard(LoopGuardTerm::NonNeg(iv));
                    add_guard(LoopGuardTerm::RowPlusLimitLeLen {
                        row,
                        limit: limit.clone(),
                        param: p,
                    });
                }
                DynIdx::Const(k) => {
                    add_guard(LoopGuardTerm::ConstLtLen {
                        limit: limit.clone(),
                        idx: k,
                        param: p,
                    });
                }
            }
            true
        };
        for bi in (hdr + 1)..=back_idx {
            let bb_id = blocks[bi].id.0;
            for (si, st) in blocks[bi].stmts.iter().enumerate() {
                if safe_vec_stmts.contains(&(bb_id, si)) {
                    continue;
                }
                let (base, index) = match &st.kind {
                    MirStmtKind::Assign {
                        value: MirRValue::IndexAccess { base, index, .. },
                        ..
                    }
                    | MirStmtKind::IndexStore { base, index, .. } => (base, index),
                    _ => continue,
                };
                if try_guard_counted(base, index) {
                    fast_safe_vec_stmts.insert((bb_id, si));
                }
            }
            if bi < back_idx && !safe_vec_calls.contains(&bb_id) {
                if let Some((base, index)) = call_vec_access(bi) {
                    if try_guard_counted(base, index) {
                        fast_safe_vec_calls.insert(bb_id);
                    }
                }
            }
        }
    } else if blocks[hdr].stmts.len() == 1 {
        // Form B: Converging two-pointer loop `lo < hi` with `lo += 1; hi -= 1;`.
        // Form C: Countdown loop `r != 1` with `v[r - 1] = ...; r -= 1;`.
        if let Some(MirTerminator::If {
            cond: MirValue::Local(cid),
            ..
        }) = &blocks[hdr].terminator
        {
            if let MirStmtKind::Assign {
                dest,
                value:
                    MirRValue::BinaryOp {
                        op,
                        left: MirValue::Local(lhs),
                        right,
                    },
            } = &blocks[hdr].stmts[0].kind
            {
                if dest == cid && is_int64(*lhs) {
                    if *op == BinOp::Lt {
                        if let MirValue::Local(rhs) = right {
                            if is_int64(*rhs) && *lhs != *rhs {
                                let (lo, hi) = (*lhs, *rhs);
                                let mut lo_ok = false;
                                let mut hi_ok = false;
                                let mut bad = false;
                                let mut lo_inc_tmps: HashSet<LocalId> = HashSet::new();
                                let mut hi_dec_tmps: HashSet<LocalId> = HashSet::new();
                                for bi in (hdr + 1)..=back_idx {
                                    let bb_id = blocks[bi].id.0;
                                    for (si, st) in blocks[bi].stmts.iter().enumerate() {
                                        if let MirStmtKind::Assign { dest: d, value } = &st.kind {
                                            if let MirRValue::BinaryOp {
                                                op: BinOp::Add,
                                                left: MirValue::Local(l),
                                                right: MirValue::Const(MirConst::Int(1, _)),
                                            } = value
                                            {
                                                if *l == lo && safe_ops.contains_key(&(bb_id, si)) {
                                                    lo_inc_tmps.insert(*d);
                                                }
                                            }
                                            if let MirRValue::BinaryOp {
                                                op: BinOp::Sub,
                                                left: MirValue::Local(l),
                                                right: MirValue::Const(MirConst::Int(1, _)),
                                            } = value
                                            {
                                                if *l == hi && safe_ops.contains_key(&(bb_id, si)) {
                                                    hi_dec_tmps.insert(*d);
                                                }
                                            }
                                            if *d == lo {
                                                if lo_inc_tmps.contains(d)
                                                    || matches!(value, MirRValue::Use(MirValue::Local(t)) if lo_inc_tmps.contains(t))
                                                {
                                                    lo_ok = true;
                                                } else {
                                                    bad = true;
                                                }
                                            }
                                            if *d == hi {
                                                if hi_dec_tmps.contains(d)
                                                    || matches!(value, MirRValue::Use(MirValue::Local(t)) if hi_dec_tmps.contains(t))
                                                {
                                                    hi_ok = true;
                                                } else {
                                                    bad = true;
                                                }
                                            }
                                        }
                                    }
                                }
                                if lo_ok && hi_ok && !bad {
                                    for bi in (hdr + 1)..=back_idx {
                                        let bb_id = blocks[bi].id.0;
                                        for (si, st) in blocks[bi].stmts.iter().enumerate() {
                                            if safe_vec_stmts.contains(&(bb_id, si)) {
                                                continue;
                                            }
                                            let (base, index) = match &st.kind {
                                                MirStmtKind::Assign {
                                                    value:
                                                        MirRValue::IndexAccess { base, index, .. },
                                                    ..
                                                }
                                                | MirStmtKind::IndexStore { base, index, .. } => {
                                                    (base, index)
                                                }
                                                _ => continue,
                                            };
                                            if let (Some(p), MirValue::Local(ix)) =
                                                (hoist.param_for(base), index)
                                            {
                                                if *ix == lo || *ix == hi {
                                                    add_guard(LoopGuardTerm::TwoPtrHiLtLen {
                                                        lo,
                                                        hi,
                                                        param: p,
                                                    });
                                                    fast_safe_vec_stmts.insert((bb_id, si));
                                                }
                                            }
                                        }
                                        if bi < back_idx && !safe_vec_calls.contains(&bb_id) {
                                            if let Some((base, index)) = call_vec_access(bi) {
                                                if let (Some(p), MirValue::Local(ix)) =
                                                    (hoist.param_for(base), index)
                                                {
                                                    if *ix == lo || *ix == hi {
                                                        add_guard(LoopGuardTerm::TwoPtrHiLtLen {
                                                            lo,
                                                            hi,
                                                            param: p,
                                                        });
                                                        fast_safe_vec_calls.insert(bb_id);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else if *op == BinOp::Ne
                        && matches!(right, MirValue::Const(MirConst::Int(1, _)))
                    {
                        // Form C: `while r != 1 { ... v[r - 1] ... r = r - 1; }`
                        let r = *lhs;
                        let mut r_dec_tmps: HashSet<LocalId> = HashSet::new();
                        let mut r_dec_stmts: Vec<(u32, usize)> = Vec::new();
                        let mut r_ok = false;
                        let mut bad = false;
                        for bi in (hdr + 1)..=back_idx {
                            let bb_id = blocks[bi].id.0;
                            for (si, st) in blocks[bi].stmts.iter().enumerate() {
                                if let MirStmtKind::Assign { dest: d, value } = &st.kind {
                                    if let MirRValue::BinaryOp {
                                        op: BinOp::Sub,
                                        left: MirValue::Local(l),
                                        right: MirValue::Const(MirConst::Int(1, _)),
                                    } = value
                                    {
                                        if *l == r {
                                            r_dec_tmps.insert(*d);
                                            r_dec_stmts.push((bb_id, si));
                                        }
                                    }
                                    if *d == r {
                                        if r_dec_tmps.contains(d)
                                            || matches!(value, MirRValue::Use(MirValue::Local(t)) if r_dec_tmps.contains(t))
                                        {
                                            r_ok = true;
                                        } else {
                                            bad = true;
                                        }
                                    }
                                }
                            }
                        }
                        if r_ok && !bad {
                            let mut any_vec = false;
                            for bi in (hdr + 1)..=back_idx {
                                let bb_id = blocks[bi].id.0;
                                for (si, st) in blocks[bi].stmts.iter().enumerate() {
                                    if safe_vec_stmts.contains(&(bb_id, si)) {
                                        continue;
                                    }
                                    let (base, index) = match &st.kind {
                                        MirStmtKind::Assign {
                                            value: MirRValue::IndexAccess { base, index, .. },
                                            ..
                                        }
                                        | MirStmtKind::IndexStore { base, index, .. } => {
                                            (base, index)
                                        }
                                        _ => continue,
                                    };
                                    if let (Some(p), MirValue::Local(ix)) =
                                        (hoist.param_for(base), index)
                                    {
                                        if r_dec_tmps.contains(ix) {
                                            add_guard(LoopGuardTerm::CountdownPosLeLen {
                                                r,
                                                param: p,
                                            });
                                            fast_safe_vec_stmts.insert((bb_id, si));
                                            any_vec = true;
                                        }
                                    }
                                }
                                if bi < back_idx && !safe_vec_calls.contains(&bb_id) {
                                    if let Some((base, index)) = call_vec_access(bi) {
                                        if let (Some(p), MirValue::Local(ix)) =
                                            (hoist.param_for(base), index)
                                        {
                                            if r_dec_tmps.contains(ix) {
                                                add_guard(LoopGuardTerm::CountdownPosLeLen {
                                                    r,
                                                    param: p,
                                                });
                                                fast_safe_vec_calls.insert(bb_id);
                                                any_vec = true;
                                            }
                                        }
                                    }
                                }
                            }
                            if any_vec {
                                for loc in r_dec_stmts {
                                    fast_safe_ops.insert(loc, SafeOp::PlainArith);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (fast_safe_vec_stmts.is_empty() && fast_safe_vec_calls.is_empty()) || guards.is_empty() {
        return None;
    }
    Some(LoopVersionPlan {
        guards,
        fast_safe_vec_stmts,
        fast_safe_vec_calls,
        fast_safe_ops,
    })
}

impl CBackend {
    pub(super) fn loop_guard_to_c(&self, g: &LoopGuardTerm, locals: &[MirLocal]) -> String {
        match g {
            LoopGuardTerm::NonNeg(v) => {
                let vn = self.local_name(*v, locals);
                format!("({vn} >= 0LL)")
            }
            LoopGuardTerm::LimitLeLen { limit, param } => {
                let lc = self.value_to_c(limit, locals);
                let pid = param.0;
                format!("(({lc}) <= 0LL || (uint64_t)({lc}) <= (uint64_t)bl_vn_{pid})")
            }
            LoopGuardTerm::LimitPlusConstLeLen {
                limit,
                offset,
                param,
            } => {
                let lc = self.value_to_c(limit, locals);
                let pid = param.0;
                format!(
                    "(({lc}) <= 0LL || (({lc}) <= (INT64_MAX - {offset}LL) && (uint64_t)(({lc}) + {offset}LL) <= (uint64_t)bl_vn_{pid}))"
                )
            }
            LoopGuardTerm::RowPlusLimitLeLen { row, limit, param } => {
                let rn = self.local_name(*row, locals);
                let lc = self.value_to_c(limit, locals);
                let pid = param.0;
                format!(
                    "(({lc}) <= 0LL || ({rn} >= 0LL && {rn} <= (INT64_MAX - ({lc})) && (uint64_t)({rn} + ({lc})) <= (uint64_t)bl_vn_{pid}))"
                )
            }
            LoopGuardTerm::ConstLtLen { limit, idx, param } => {
                let lc = self.value_to_c(limit, locals);
                let pid = param.0;
                let need = idx.saturating_add(1);
                format!("(({lc}) <= 0LL || {need}ULL <= (uint64_t)bl_vn_{pid})")
            }
            LoopGuardTerm::TwoPtrHiLtLen { lo, hi, param } => {
                let ln = self.local_name(*lo, locals);
                let hn = self.local_name(*hi, locals);
                let pid = param.0;
                format!(
                    "({ln} >= 0LL && ({ln} >= {hn} || (uint64_t)({hn}) < (uint64_t)bl_vn_{pid}))"
                )
            }
            LoopGuardTerm::CountdownPosLeLen { r, param } => {
                let rn = self.local_name(*r, locals);
                let pid = param.0;
                format!("({rn} > 0LL && (uint64_t)({rn}) <= (uint64_t)bl_vn_{pid})")
            }
        }
    }

    pub(super) fn emit_unroll_jam_fma4(&mut self, uj: &UnrollJamFma4, locals: &[MirLocal]) {
        let k = self.local_name(uj.k_iv, locals);
        let nk = self.value_to_c(&uj.k_limit, locals);
        let j = self.local_name(uj.j_iv, locals);
        let nj = self.value_to_c(&uj.j_limit, locals);
        let rc = self.local_name(uj.row_c, locals);
        let ra = self.local_name(uj.row_a, locals);
        let sb = self.value_to_c(&uj.stride_b, locals);
        let out_id = uj.out_param.0;
        let b_id = uj.b_param.0;
        let a_id = uj.a_param.0;
        let alp_prefix = uj
            .alpha
            .as_ref()
            .map(|a| format!("({}) * ", self.value_to_c(a, locals)))
            .unwrap_or_default();
        self.writeln("{");
        self.write_indent();
        writeln!(
            self.output,
            "for (; ({nk}) > 3LL && ({k}) < (({nk}) - 3LL); {k} += 4LL) {{"
        )
        .unwrap();
        self.indent += 1;
        for u in 0..4 {
            let k_off = if u == 0 {
                k.clone()
            } else {
                format!("({k} + {u}LL)")
            };
            self.write_indent();
            writeln!(
                self.output,
                "double __uj_s{u} = {alp_prefix}bl_vtp_{a_id}[(size_t)({ra} + {k_off})];"
            )
            .unwrap();
            self.write_indent();
            writeln!(self.output, "int64_t __uj_rb{u} = ({k_off} * ({sb}));").unwrap();
        }
        self.output
            .push_str("#if defined(__GNUC__) && !defined(__clang__)\n#pragma GCC ivdep\n#elif defined(__clang__)\n#pragma clang loop vectorize(assume_safety)\n#endif\n");
        self.write_indent();
        writeln!(self.output, "for ({j} = 0LL; {j} < ({nj}); {j} += 1LL) {{").unwrap();
        self.indent += 1;
        self.write_indent();
        writeln!(
            self.output,
            "double __uj_c = bl_vtp_{out_id}[(size_t)({rc} + {j})];"
        )
        .unwrap();
        for u in 0..4 {
            self.write_indent();
            if uj.use_fma {
                writeln!(
                    self.output,
                    "__uj_c = fma(__uj_s{u}, bl_vtp_{b_id}[(size_t)(__uj_rb{u} + {j})], __uj_c);"
                )
                .unwrap();
            } else {
                writeln!(
                    self.output,
                    "__uj_c = (__uj_c + (__uj_s{u} * bl_vtp_{b_id}[(size_t)(__uj_rb{u} + {j})]));"
                )
                .unwrap();
            }
        }
        self.write_indent();
        writeln!(
            self.output,
            "bl_vtp_{out_id}[(size_t)({rc} + {j})] = __uj_c;"
        )
        .unwrap();
        self.indent -= 1;
        self.writeln("}");
        self.indent -= 1;
        self.writeln("}");
        self.writeln("}");
    }
}
