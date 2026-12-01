// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.

//! Sound intra-procedural interval range analysis for C codegen (`-O 1..3`).
//!
//! Computes a sound over-approximation `[lo, hi]` (in `i128`) of every
//! non-address-taken integer local at each MIR statement. When an integer
//! arithmetic operation is mathematically proven unable to overflow or trap
//! (for every possible execution), the C backend can emit plain C arithmetic
//! (or exact unsigned shift/remainder for proven-non-negative dividends) with
//! zero undefined behavior and identical semantics.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::codegen::ir::{
    BinOp, IntSize, Linkage, LocalId, MirBlock, MirConst, MirFunction, MirModule, MirRValue,
    MirStmtKind, MirTerminator, MirType, MirValue, UnaryOp,
};

/// Proven-safe lowering for a specific MIR statement `(block_id, stmt_idx)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SafeOp {
    /// `+`, `-`, `*`, or unary `-` proven to stay within `[type_min, type_max]`.
    PlainArith,
    /// `/` or `%` proven to have non-zero divisor and (for signed) no `MIN / -1`.
    PlainDivRem,
    /// Signed `a / 2^k` where `a >= 0` is proven: exact unsigned right-shift.
    UnsignedShiftDiv(u32),
    /// Signed `a % c` where `a >= 0` and `c > 0` constant are proven: exact unsigned rem.
    UnsignedConstRem(u128),
}

/// Closed integer interval `[lo, hi]` with `lo <= hi`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Interval {
    lo: i128,
    hi: i128,
}

impl Interval {
    fn const_val(v: i128) -> Self {
        Self { lo: v, hi: v }
    }

    fn join(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    fn intersect(self, other: Self) -> Option<Self> {
        let lo = self.lo.max(other.lo);
        let hi = self.hi.min(other.hi);
        if lo <= hi {
            Some(Self { lo, hi })
        } else {
            None
        }
    }

    fn contains_bounds(self, bounds: Self) -> bool {
        self.lo >= bounds.lo && self.hi <= bounds.hi
    }

    fn clamp(self, bounds: Self) -> Self {
        let lo = self.lo.max(bounds.lo).min(bounds.hi);
        let hi = self.hi.min(bounds.hi).max(bounds.lo);
        if lo <= hi {
            Self { lo, hi }
        } else {
            bounds
        }
    }
}

/// Abstract facts known to hold when a boolean local evaluates to `true` or `false`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum BoolFact {
    /// Unreachable (e.g. `true` branch of literal `false`).
    Impossible,
    /// Conjunction of `(local_id, interval)` refinements.
    Refine(Vec<(LocalId, Interval)>),
}

impl BoolFact {
    fn top() -> Self {
        Self::Refine(Vec::new())
    }

    fn join(a: &Self, b: &Self) -> Self {
        match (a, b) {
            (Self::Impossible, other) | (other, Self::Impossible) => other.clone(),
            (Self::Refine(ra), Self::Refine(rb)) => {
                if ra.is_empty() || rb.is_empty() {
                    return Self::top();
                }
                let mut out = Vec::new();
                for (id, iva) in ra {
                    if let Some((_, ivb)) = rb.iter().find(|(bid, _)| bid == id) {
                        out.push((*id, iva.join(*ivb)));
                    }
                }
                Self::Refine(out)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    /// Interval per local (`None` for non-integer or unmodeled locals).
    vars: Vec<Option<Interval>>,
    /// For boolean locals: `(when_true, when_false)` refinement facts.
    bools: HashMap<LocalId, (BoolFact, BoolFact)>,
}

impl State {
    fn join_with(&mut self, other: &Self, widen: bool, tops: &[Option<Interval>]) -> bool {
        let mut changed = false;
        for (i, slot) in self.vars.iter_mut().enumerate() {
            let Some(other_iv) = other.vars[i] else {
                continue;
            };
            match slot {
                None => {
                    *slot = Some(other_iv);
                    changed = true;
                }
                Some(cur) => {
                    let mut next = cur.join(other_iv);
                    if widen {
                        if let Some(top) = tops[i] {
                            if next.lo < cur.lo {
                                next.lo = top.lo;
                            }
                            if next.hi > cur.hi {
                                next.hi = top.hi;
                            }
                        }
                    }
                    if next != *cur {
                        *cur = next;
                        changed = true;
                    }
                }
            }
        }
        // Join boolean facts: keep keys present in both (or when one side is Impossible).
        let mut next_bools = HashMap::new();
        for (k, (at, af)) in &self.bools {
            if let Some((bt, bf)) = other.bools.get(k) {
                let jt = BoolFact::join(at, bt);
                let jf = BoolFact::join(af, bf);
                if jt != BoolFact::top() || jf != BoolFact::top() {
                    next_bools.insert(*k, (jt, jf));
                }
            }
        }
        if next_bools != self.bools {
            self.bools = next_bools;
            changed = true;
        }
        changed
    }

    fn apply_fact(&mut self, fact: &BoolFact, escaped: &HashSet<LocalId>) -> bool {
        match fact {
            BoolFact::Impossible => false,
            BoolFact::Refine(refs) => {
                for (id, iv) in refs {
                    if escaped.contains(id) {
                        continue;
                    }
                    if let Some(Some(cur)) = self.vars.get_mut(id.0 as usize) {
                        match cur.intersect(*iv) {
                            Some(narrowed) => *cur = narrowed,
                            None => return false,
                        }
                    }
                }
                true
            }
        }
    }
}

fn int_type_bounds(size: IntSize, signed: bool) -> Option<Interval> {
    match (size, signed) {
        (IntSize::I8, true) => Some(Interval {
            lo: i8::MIN as i128,
            hi: i8::MAX as i128,
        }),
        (IntSize::I16, true) => Some(Interval {
            lo: i16::MIN as i128,
            hi: i16::MAX as i128,
        }),
        (IntSize::I32, true) => Some(Interval {
            lo: i32::MIN as i128,
            hi: i32::MAX as i128,
        }),
        (IntSize::I64 | IntSize::ISize, true) => Some(Interval {
            lo: i64::MIN as i128,
            hi: i64::MAX as i128,
        }),
        (IntSize::I128, true) => Some(Interval {
            lo: i128::MIN,
            hi: i128::MAX,
        }),
        (IntSize::I8, false) => Some(Interval {
            lo: 0,
            hi: u8::MAX as i128,
        }),
        (IntSize::I16, false) => Some(Interval {
            lo: 0,
            hi: u16::MAX as i128,
        }),
        (IntSize::I32, false) => Some(Interval {
            lo: 0,
            hi: u32::MAX as i128,
        }),
        (IntSize::I64 | IntSize::ISize, false) => Some(Interval {
            lo: 0,
            hi: u64::MAX as i128,
        }),
        // u128 upper bound exceeds i128::MAX; leave unmodeled (always safe/checked).
        (IntSize::I128, false) => None,
    }
}

fn int_bit_width(size: IntSize) -> u32 {
    match size {
        IntSize::I8 => 8,
        IntSize::I16 => 16,
        IntSize::I32 => 32,
        IntSize::I64 | IntSize::ISize => 64,
        IntSize::I128 => 128,
    }
}

fn next_pow2_minus_1(v: i128) -> Option<i128> {
    if v < 0 {
        return None;
    }
    if v == 0 {
        return Some(0);
    }
    let bits = 128 - v.leading_zeros();
    if bits >= 127 {
        return None;
    }
    Some((1i128 << bits) - 1)
}

fn collect_escaped_locals(func: &MirFunction) -> HashSet<LocalId> {
    let mut escaped = HashSet::new();
    let Some(blocks) = &func.blocks else {
        return escaped;
    };
    for block in blocks {
        for stmt in &block.stmts {
            if let MirStmtKind::Assign { value, .. } = &stmt.kind {
                if let MirRValue::Ref { place, .. } | MirRValue::AddressOf { place, .. } = value {
                    escaped.insert(place.local);
                }
            }
        }
    }
    escaped
}

fn eval_value(val: &MirValue, state: &State, tops: &[Option<Interval>]) -> Option<Interval> {
    match val {
        MirValue::Const(MirConst::Int(v, _)) => Some(Interval::const_val(*v)),
        MirValue::Const(MirConst::Uint(v, _)) => i128::try_from(*v).ok().map(Interval::const_val),
        MirValue::Local(id) => state
            .vars
            .get(id.0 as usize)
            .copied()
            .flatten()
            .or_else(|| tops.get(id.0 as usize).copied().flatten()),
        _ => None,
    }
}

fn preferred_int_ty(
    left: &MirValue,
    right: &MirValue,
    func: &MirFunction,
) -> Option<(IntSize, bool)> {
    let ty_of = |v: &MirValue| -> Option<(IntSize, bool)> {
        match v {
            MirValue::Local(id) => match func.locals.get(id.0 as usize)?.ty {
                MirType::Int(sz, s) => Some((sz, s)),
                _ => None,
            },
            MirValue::Const(MirConst::Int(_, MirType::Int(sz, s)))
            | MirValue::Const(MirConst::Uint(_, MirType::Int(sz, s))) => Some((*sz, *s)),
            _ => None,
        }
    };
    // Prefer local type over constant type (matching CBackend::preferred_int_type).
    if let MirValue::Local(_) = left {
        if let Some(t) = ty_of(left) {
            return Some(t);
        }
    }
    if let MirValue::Local(_) = right {
        if let Some(t) = ty_of(right) {
            return Some(t);
        }
    }
    ty_of(left).or_else(|| ty_of(right))
}

fn eval_binop(
    op: BinOp,
    l: Interval,
    r: Interval,
    size: IntSize,
    signed: bool,
    bounds: Interval,
) -> (Interval, Option<SafeOp>) {
    match op {
        BinOp::Add => {
            if let (Some(lo), Some(hi)) = (l.lo.checked_add(r.lo), l.hi.checked_add(r.hi)) {
                let res = Interval { lo, hi };
                if res.contains_bounds(bounds) {
                    return (res, Some(SafeOp::PlainArith));
                }
                return (res.clamp(bounds), None);
            }
            (bounds, None)
        }
        BinOp::Sub => {
            if let (Some(lo), Some(hi)) = (l.lo.checked_sub(r.hi), l.hi.checked_sub(r.lo)) {
                let res = Interval { lo, hi };
                if res.contains_bounds(bounds) {
                    return (res, Some(SafeOp::PlainArith));
                }
                return (res.clamp(bounds), None);
            }
            (bounds, None)
        }
        BinOp::Mul => {
            let p1 = l.lo.checked_mul(r.lo);
            let p2 = l.lo.checked_mul(r.hi);
            let p3 = l.hi.checked_mul(r.lo);
            let p4 = l.hi.checked_mul(r.hi);
            if let (Some(a), Some(b), Some(c), Some(d)) = (p1, p2, p3, p4) {
                let res = Interval {
                    lo: a.min(b).min(c).min(d),
                    hi: a.max(b).max(c).max(d),
                };
                if res.contains_bounds(bounds) {
                    return (res, Some(SafeOp::PlainArith));
                }
                return (res.clamp(bounds), None);
            }
            (bounds, None)
        }
        BinOp::Div => {
            let div_nonzero = r.lo > 0 || r.hi < 0;
            let no_min_neg1 = !signed || !(l.lo <= bounds.lo && r.lo <= -1 && r.hi >= -1);
            let safe = if div_nonzero && no_min_neg1 {
                if signed
                    && l.lo >= 0
                    && r.lo == r.hi
                    && r.lo > 0
                    && (r.lo as u128).is_power_of_two()
                {
                    let shift = (r.lo as u128).trailing_zeros();
                    if shift < int_bit_width(size) {
                        Some(SafeOp::UnsignedShiftDiv(shift))
                    } else {
                        Some(SafeOp::PlainDivRem)
                    }
                } else {
                    Some(SafeOp::PlainDivRem)
                }
            } else {
                None
            };
            let res = if r.lo > 0 {
                let lo = if l.lo >= 0 { l.lo / r.hi } else { l.lo / r.lo };
                let hi = if l.hi >= 0 { l.hi / r.lo } else { l.hi / r.hi };
                Interval { lo, hi }.clamp(bounds)
            } else {
                bounds
            };
            (res, safe)
        }
        BinOp::Rem => {
            let div_nonzero = r.lo > 0 || r.hi < 0;
            let no_min_neg1 = !signed || !(l.lo <= bounds.lo && r.lo <= -1 && r.hi >= -1);
            let safe = if div_nonzero && no_min_neg1 {
                if signed && l.lo >= 0 && r.lo == r.hi && r.lo > 0 {
                    Some(SafeOp::UnsignedConstRem(r.lo as u128))
                } else {
                    Some(SafeOp::PlainDivRem)
                }
            } else {
                None
            };
            let res = if r.lo > 0 {
                let max_rem = r.hi - 1;
                if l.lo >= 0 {
                    Interval {
                        lo: 0,
                        hi: l.hi.min(max_rem),
                    }
                    .clamp(bounds)
                } else {
                    Interval {
                        lo: -max_rem,
                        hi: max_rem,
                    }
                    .clamp(bounds)
                }
            } else {
                bounds
            };
            (res, safe)
        }
        BinOp::BitAnd => {
            let res = match (l.lo >= 0, r.lo >= 0) {
                (true, true) => Interval {
                    lo: 0,
                    hi: l.hi.min(r.hi),
                },
                (true, false) => Interval { lo: 0, hi: l.hi },
                (false, true) => Interval { lo: 0, hi: r.hi },
                (false, false) => bounds,
            };
            (res.clamp(bounds), None)
        }
        BinOp::BitXor | BinOp::BitOr => {
            if l.lo >= 0 && r.lo >= 0 {
                if let Some(hi) = next_pow2_minus_1(l.hi.max(r.hi)) {
                    return (Interval { lo: 0, hi }.clamp(bounds), None);
                }
            }
            (bounds, None)
        }
        BinOp::Shr => {
            let bits = int_bit_width(size) as i128;
            if l.lo >= 0 && r.lo == r.hi && r.lo >= 0 && r.lo < bits {
                let sh = r.lo as u32;
                return (
                    Interval {
                        lo: l.lo >> sh,
                        hi: l.hi >> sh,
                    }
                    .clamp(bounds),
                    None,
                );
            }
            (bounds, None)
        }
        BinOp::Shl => {
            let bits = int_bit_width(size) as i128;
            if l.lo >= 0 && r.lo == r.hi && r.lo >= 0 && r.lo < bits {
                let sh = r.lo as u32;
                if let (Some(lo), Some(hi)) = (l.lo.checked_shl(sh), l.hi.checked_shl(sh)) {
                    let res = Interval { lo, hi };
                    if res.contains_bounds(bounds) {
                        return (res, None);
                    }
                }
            }
            (bounds, None)
        }
        _ => (bounds, None),
    }
}

fn cmp_facts(
    op: BinOp,
    left: &MirValue,
    right: &MirValue,
    state: &State,
    tops: &[Option<Interval>],
    escaped: &HashSet<LocalId>,
) -> (BoolFact, BoolFact) {
    let Some(lv) = eval_value(left, state, tops) else {
        return (BoolFact::top(), BoolFact::top());
    };
    let Some(rv) = eval_value(right, state, tops) else {
        return (BoolFact::top(), BoolFact::top());
    };
    let mut t_refs = Vec::new();
    let mut f_refs = Vec::new();

    let push_ref = |refs: &mut Vec<(LocalId, Interval)>, id: LocalId, iv: Interval| {
        if !escaped.contains(&id) {
            if let Some(Some(cur)) = state.vars.get(id.0 as usize) {
                if let Some(narrowed) = cur.intersect(iv) {
                    refs.push((id, narrowed));
                }
            }
        }
    };

    if let MirValue::Local(lid) = left {
        match op {
            BinOp::Lt => {
                if let Some(hi) = rv.hi.checked_sub(1) {
                    push_ref(&mut t_refs, *lid, Interval { lo: i128::MIN, hi });
                }
                push_ref(
                    &mut f_refs,
                    *lid,
                    Interval {
                        lo: rv.lo,
                        hi: i128::MAX,
                    },
                );
            }
            BinOp::Le => {
                push_ref(
                    &mut t_refs,
                    *lid,
                    Interval {
                        lo: i128::MIN,
                        hi: rv.hi,
                    },
                );
                if let Some(lo) = rv.lo.checked_add(1) {
                    push_ref(&mut f_refs, *lid, Interval { lo, hi: i128::MAX });
                }
            }
            BinOp::Gt => {
                if let Some(lo) = rv.lo.checked_add(1) {
                    push_ref(&mut t_refs, *lid, Interval { lo, hi: i128::MAX });
                }
                push_ref(
                    &mut f_refs,
                    *lid,
                    Interval {
                        lo: i128::MIN,
                        hi: rv.hi,
                    },
                );
            }
            BinOp::Ge => {
                push_ref(
                    &mut t_refs,
                    *lid,
                    Interval {
                        lo: rv.lo,
                        hi: i128::MAX,
                    },
                );
                if let Some(hi) = rv.hi.checked_sub(1) {
                    push_ref(&mut f_refs, *lid, Interval { lo: i128::MIN, hi });
                }
            }
            BinOp::Eq => {
                push_ref(&mut t_refs, *lid, rv);
            }
            BinOp::Ne => {
                push_ref(&mut f_refs, *lid, rv);
            }
            _ => {}
        }
    }
    if let MirValue::Local(rid) = right {
        match op {
            BinOp::Lt => {
                if let Some(lo) = lv.lo.checked_add(1) {
                    push_ref(&mut t_refs, *rid, Interval { lo, hi: i128::MAX });
                }
                push_ref(
                    &mut f_refs,
                    *rid,
                    Interval {
                        lo: i128::MIN,
                        hi: lv.hi,
                    },
                );
            }
            BinOp::Le => {
                push_ref(
                    &mut t_refs,
                    *rid,
                    Interval {
                        lo: lv.lo,
                        hi: i128::MAX,
                    },
                );
                if let Some(hi) = lv.hi.checked_sub(1) {
                    push_ref(&mut f_refs, *rid, Interval { lo: i128::MIN, hi });
                }
            }
            BinOp::Gt => {
                if let Some(hi) = lv.hi.checked_sub(1) {
                    push_ref(&mut t_refs, *rid, Interval { lo: i128::MIN, hi });
                }
                push_ref(
                    &mut f_refs,
                    *rid,
                    Interval {
                        lo: lv.lo,
                        hi: i128::MAX,
                    },
                );
            }
            BinOp::Ge => {
                push_ref(
                    &mut t_refs,
                    *rid,
                    Interval {
                        lo: i128::MIN,
                        hi: lv.hi,
                    },
                );
                if let Some(lo) = lv.lo.checked_add(1) {
                    push_ref(&mut f_refs, *rid, Interval { lo, hi: i128::MAX });
                }
            }
            BinOp::Eq => {
                push_ref(&mut t_refs, *rid, lv);
            }
            BinOp::Ne => {
                push_ref(&mut f_refs, *rid, lv);
            }
            _ => {}
        }
    }

    (BoolFact::Refine(t_refs), BoolFact::Refine(f_refs))
}

fn step_stmt(
    stmt: &MirStmtKind,
    state: &mut State,
    func: &MirFunction,
    tops: &[Option<Interval>],
    escaped: &HashSet<LocalId>,
    record: Option<&mut Option<SafeOp>>,
) {
    let MirStmtKind::Assign { dest, value } = stmt else {
        return;
    };
    let dest_idx = dest.0 as usize;
    let dest_ty = func.locals.get(dest_idx).map(|l| &l.ty);

    // Handle boolean local facts (for branch refinement).
    if matches!(dest_ty, Some(MirType::Bool)) {
        let fact = match value {
            MirRValue::Use(MirValue::Const(MirConst::Bool(true))) => {
                (BoolFact::top(), BoolFact::Impossible)
            }
            MirRValue::Use(MirValue::Const(MirConst::Bool(false))) => {
                (BoolFact::Impossible, BoolFact::top())
            }
            MirRValue::Use(MirValue::Local(src)) => state
                .bools
                .get(src)
                .cloned()
                .unwrap_or_else(|| (BoolFact::top(), BoolFact::top())),
            MirRValue::BinaryOp { op, left, right }
                if matches!(
                    op,
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
                ) =>
            {
                cmp_facts(*op, left, right, state, tops, escaped)
            }
            MirRValue::UnaryOp {
                op: UnaryOp::Not,
                operand: MirValue::Local(src),
            } => state
                .bools
                .get(src)
                .map(|(t, f)| (f.clone(), t.clone()))
                .unwrap_or_else(|| (BoolFact::top(), BoolFact::top())),
            _ => (BoolFact::top(), BoolFact::top()),
        };
        if fact.0 != BoolFact::top() || fact.1 != BoolFact::top() {
            state.bools.insert(*dest, fact);
        } else {
            state.bools.remove(dest);
        }
        return;
    }

    // Any write to an integer local invalidates boolean facts mentioning that local.
    state.bools.retain(|_, (t, f)| {
        let mentions = |bf: &BoolFact| match bf {
            BoolFact::Impossible => false,
            BoolFact::Refine(refs) => refs.iter().any(|(id, _)| id == dest),
        };
        !mentions(t) && !mentions(f)
    });

    if escaped.contains(dest) {
        if let Some(top) = tops.get(dest_idx).copied().flatten() {
            state.vars[dest_idx] = Some(top);
        }
        return;
    }

    let Some(dest_top) = tops.get(dest_idx).copied().flatten() else {
        return;
    };

    let (next_iv, safe_op) = match value {
        MirRValue::Use(v) => (
            eval_value(v, state, tops)
                .unwrap_or(dest_top)
                .clamp(dest_top),
            None,
        ),
        MirRValue::BinaryOp { op, left, right } => {
            if let Some((sz, signed)) = preferred_int_ty(left, right, func) {
                if let (Some(bounds), Some(lv), Some(rv)) = (
                    int_type_bounds(sz, signed),
                    eval_value(left, state, tops),
                    eval_value(right, state, tops),
                ) {
                    eval_binop(*op, lv, rv, sz, signed, bounds)
                } else {
                    (dest_top, None)
                }
            } else {
                (dest_top, None)
            }
        }
        MirRValue::UnaryOp {
            op: UnaryOp::Neg,
            operand,
        } => {
            if let Some(MirType::Int(sz, true)) = dest_ty {
                if let (Some(bounds), Some(ov)) =
                    (int_type_bounds(*sz, true), eval_value(operand, state, tops))
                {
                    if let (Some(lo), Some(hi)) = (ov.hi.checked_neg(), ov.lo.checked_neg()) {
                        let res = Interval { lo, hi };
                        if res.contains_bounds(bounds) {
                            (res, Some(SafeOp::PlainArith))
                        } else {
                            (res.clamp(bounds), None)
                        }
                    } else {
                        (dest_top, None)
                    }
                } else {
                    (dest_top, None)
                }
            } else {
                (dest_top, None)
            }
        }
        MirRValue::Cast { value: inner, .. } => {
            if let Some(iv) = eval_value(inner, state, tops) {
                if iv.contains_bounds(dest_top) {
                    (iv, None)
                } else {
                    (dest_top, None)
                }
            } else {
                (dest_top, None)
            }
        }
        _ => (dest_top, None),
    };

    state.vars[dest_idx] = Some(next_iv.clamp(dest_top));
    if let Some(slot) = record {
        *slot = safe_op;
    }
}

/// Compute exact CFG backedges `(from_idx, to_idx)` via 3-color iterative DFS from block 0.
fn compute_backedges(
    blocks: &[MirBlock],
    block_index: &HashMap<u32, usize>,
) -> HashSet<(usize, usize)> {
    let mut backedges = HashSet::new();
    let n = blocks.len();
    if n == 0 {
        return backedges;
    }
    // 0 = white, 1 = gray (on stack), 2 = black (finished)
    let mut color = vec![0u8; n];
    let succs = |bi: usize| -> Vec<usize> {
        let mut out = Vec::new();
        let mut push = |id: u32| {
            if let Some(&ti) = block_index.get(&id) {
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

    let mut stack: Vec<(usize, Vec<usize>, usize)> = Vec::new();
    color[0] = 1;
    let s0 = succs(0);
    stack.push((0, s0, 0));
    while let Some((u, children, idx)) = stack.last_mut() {
        if *idx < children.len() {
            let v = children[*idx];
            *idx += 1;
            let u_val = *u;
            if color[v] == 1 {
                backedges.insert((u_val, v));
            } else if color[v] == 0 {
                color[v] = 1;
                let sv = succs(v);
                stack.push((v, sv, 0));
            }
        } else {
            let u_val = *u;
            color[u_val] = 2;
            stack.pop();
        }
    }
    backedges
}

struct FnSummary {
    safe_ops: HashMap<(u32, usize), SafeOp>,
    ret_iv: Option<Interval>,
    calls: Vec<(String, Vec<Option<Interval>>)>,
}

fn callee_fn_name(val: &MirValue) -> Option<&str> {
    match val {
        MirValue::Function(name) => Some(name.as_ref()),
        _ => None,
    }
}

fn analyze_function_with(
    func: &MirFunction,
    param_override: Option<&[Option<Interval>]>,
    ret_summaries: &HashMap<String, Option<Interval>>,
    collect_safe: bool,
) -> FnSummary {
    let mut safe_ops = HashMap::new();
    let mut ret_iv: Option<Interval> = None;
    let mut calls: Vec<(String, Vec<Option<Interval>>)> = Vec::new();
    let Some(blocks) = &func.blocks else {
        return FnSummary {
            safe_ops,
            ret_iv,
            calls,
        };
    };
    if blocks.is_empty() {
        return FnSummary {
            safe_ops,
            ret_iv,
            calls,
        };
    }

    let escaped = collect_escaped_locals(func);
    let tops: Vec<Option<Interval>> = func
        .locals
        .iter()
        .map(|l| match l.ty {
            MirType::Int(sz, signed) => int_type_bounds(sz, signed),
            _ => None,
        })
        .collect();

    let block_index: HashMap<u32, usize> = blocks
        .iter()
        .enumerate()
        .map(|(idx, b)| (b.id.0, idx))
        .collect();
    let backedges = compute_backedges(blocks, &block_index);

    let mut block_in: Vec<Option<State>> = vec![None; blocks.len()];
    let mut visits: Vec<u32> = vec![0; blocks.len()];
    let mut worklist: VecDeque<usize> = VecDeque::new();

    // Entry state: integer locals start at TOP, with optional sound parameter narrowing.
    let mut entry_vars = tops.clone();
    if let Some(p_ivs) = param_override {
        let mut p_idx = 0usize;
        for (li, local) in func.locals.iter().enumerate() {
            if local.is_param {
                if let (Some(Some(piv)), Some(top)) = (p_ivs.get(p_idx), tops[li]) {
                    if !escaped.contains(&LocalId(li as u32)) {
                        entry_vars[li] = Some(piv.clamp(top));
                    }
                }
                p_idx += 1;
            }
        }
    }

    block_in[0] = Some(State {
        vars: entry_vars,
        bools: HashMap::new(),
    });
    worklist.push_back(0);

    // Fixed-point iteration: only widen on true DFS backedges after 16 visits.
    const WIDEN_AFTER: u32 = 16;
    let max_steps = blocks.len().saturating_mul(128).max(1024);
    let mut steps = 0usize;

    while let Some(bi) = worklist.pop_front() {
        steps += 1;
        if steps > max_steps {
            // Sound fallback: return TOP return and no safe ops.
            let ret_top = match func.sig.ret {
                MirType::Int(sz, signed) => int_type_bounds(sz, signed),
                _ => None,
            };
            return FnSummary {
                safe_ops: HashMap::new(),
                ret_iv: ret_top,
                calls: Vec::new(),
            };
        }
        let Some(mut state) = block_in[bi].clone() else {
            continue;
        };
        let block = &blocks[bi];
        for stmt in &block.stmts {
            step_stmt(&stmt.kind, &mut state, func, &tops, &escaped, None);
        }

        let mut propagate = |target_id: u32, edge_state: State| {
            let Some(&ti) = block_index.get(&target_id) else {
                return;
            };
            match &mut block_in[ti] {
                None => {
                    block_in[ti] = Some(edge_state);
                    worklist.push_back(ti);
                }
                Some(existing) => {
                    let is_backedge = backedges.contains(&(bi, ti));
                    if is_backedge {
                        visits[ti] = visits[ti].saturating_add(1);
                    }
                    let widen = is_backedge && visits[ti] >= WIDEN_AFTER;
                    if existing.join_with(&edge_state, widen, &tops) {
                        worklist.push_back(ti);
                    }
                }
            }
        };

        match &block.terminator {
            Some(MirTerminator::Goto(target)) => {
                propagate(target.0, state);
            }
            Some(MirTerminator::If {
                cond,
                then_block,
                else_block,
            }) => {
                let (t_fact, f_fact) = match cond {
                    MirValue::Local(id) => state
                        .bools
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| (BoolFact::top(), BoolFact::top())),
                    MirValue::Const(MirConst::Bool(true)) => {
                        (BoolFact::top(), BoolFact::Impossible)
                    }
                    MirValue::Const(MirConst::Bool(false)) => {
                        (BoolFact::Impossible, BoolFact::top())
                    }
                    _ => (BoolFact::top(), BoolFact::top()),
                };
                let mut t_state = state.clone();
                if t_state.apply_fact(&t_fact, &escaped) {
                    propagate(then_block.0, t_state);
                }
                let mut f_state = state;
                if f_state.apply_fact(&f_fact, &escaped) {
                    propagate(else_block.0, f_state);
                }
            }
            Some(MirTerminator::Call {
                func: callee,
                dest,
                target: Some(target),
                ..
            }) => {
                if let Some(d) = dest {
                    let idx = d.0 as usize;
                    if let Some(top) = tops.get(idx).copied().flatten() {
                        let summary_iv = callee_fn_name(callee)
                            .and_then(|n| ret_summaries.get(n))
                            .copied()
                            .flatten();
                        state.vars[idx] = Some(
                            summary_iv
                                .filter(|_| !escaped.contains(d))
                                .map(|iv| iv.clamp(top))
                                .unwrap_or(top),
                        );
                    }
                    state.bools.remove(d);
                    state.bools.retain(|_, (t, f)| {
                        let mentions = |bf: &BoolFact| match bf {
                            BoolFact::Impossible => false,
                            BoolFact::Refine(refs) => refs.iter().any(|(id, _)| id == d),
                        };
                        !mentions(t) && !mentions(f)
                    });
                }
                propagate(target.0, state);
            }
            Some(MirTerminator::Switch {
                targets, default, ..
            }) => {
                for (_, target) in targets {
                    propagate(target.0, state.clone());
                }
                propagate(default.0, state);
            }
            Some(MirTerminator::Drop { target, .. })
            | Some(MirTerminator::Assert { target, .. }) => {
                propagate(target.0, state);
            }
            _ => {}
        }
    }

    // Final pass over the converged fixed point to collect safe ops, return range, and call args.
    let ret_top = match func.sig.ret {
        MirType::Int(sz, signed) => int_type_bounds(sz, signed),
        _ => None,
    };
    for (bi, block) in blocks.iter().enumerate() {
        let Some(mut state) = block_in[bi].clone() else {
            continue;
        };
        for (si, stmt) in block.stmts.iter().enumerate() {
            if collect_safe {
                let mut safe = None;
                step_stmt(
                    &stmt.kind,
                    &mut state,
                    func,
                    &tops,
                    &escaped,
                    Some(&mut safe),
                );
                if let Some(op) = safe {
                    safe_ops.insert((block.id.0, si), op);
                }
            } else {
                step_stmt(&stmt.kind, &mut state, func, &tops, &escaped, None);
            }
        }
        match &block.terminator {
            Some(MirTerminator::Return(Some(val))) => {
                if let Some(top) = ret_top {
                    let iv = eval_value(val, &state, &tops).unwrap_or(top).clamp(top);
                    ret_iv = Some(match ret_iv {
                        None => iv,
                        Some(cur) => cur.join(iv),
                    });
                }
            }
            Some(MirTerminator::Call {
                func: callee, args, ..
            }) => {
                if let Some(name) = callee_fn_name(callee) {
                    let arg_ivs: Vec<Option<Interval>> =
                        args.iter().map(|a| eval_value(a, &state, &tops)).collect();
                    calls.push((name.to_string(), arg_ivs));
                }
            }
            _ => {}
        }
    }

    FnSummary {
        safe_ops,
        ret_iv,
        calls,
    }
}

/// Collect function names whose address is used outside a direct Call callee position.
fn collect_addr_taken_fns(module: &MirModule) -> HashSet<String> {
    fn scan_val(v: &MirValue, taken: &mut HashSet<String>) {
        if let MirValue::Function(name) = v {
            taken.insert(name.to_string());
        }
    }
    fn scan_rval(rv: &MirRValue, taken: &mut HashSet<String>) {
        match rv {
            MirRValue::Use(v) => scan_val(v, taken),
            MirRValue::BinaryOp { left, right, .. } => {
                scan_val(left, taken);
                scan_val(right, taken);
            }
            MirRValue::UnaryOp { operand, .. } => scan_val(operand, taken),
            MirRValue::Cast { value, .. } => scan_val(value, taken),
            MirRValue::Aggregate { operands, .. } => {
                for o in operands {
                    scan_val(o, taken);
                }
            }
            MirRValue::Repeat { value, .. } => scan_val(value, taken),
            _ => {}
        }
    }
    let mut taken = HashSet::new();
    for func in &module.functions {
        let Some(blocks) = &func.blocks else {
            continue;
        };
        for block in blocks {
            for stmt in &block.stmts {
                match &stmt.kind {
                    MirStmtKind::Assign { value, .. }
                    | MirStmtKind::DerefAssign { value, .. }
                    | MirStmtKind::FieldDerefAssign { value, .. }
                    | MirStmtKind::FieldAssign { value, .. }
                    | MirStmtKind::IndexStore { value, .. }
                    | MirStmtKind::GlobalStore { value, .. } => scan_rval(value, &mut taken),
                    _ => {}
                }
            }
            if let Some(MirTerminator::Call { args, .. }) = &block.terminator {
                for a in args {
                    scan_val(a, &mut taken);
                }
            } else if let Some(MirTerminator::Return(Some(v))) = &block.terminator {
                scan_val(v, &mut taken);
            }
        }
    }
    taken
}

/// Sound module-wide interval analysis with inter-procedural parameter and return summaries
/// for module-closed internal functions.
pub(super) fn analyze_module(module: &MirModule) -> HashMap<String, HashMap<(u32, usize), SafeOp>> {
    let addr_taken = collect_addr_taken_fns(module);
    let closed_fns: HashSet<String> = module
        .functions
        .iter()
        .filter(|f| {
            f.blocks.is_some()
                && !f.is_public
                && f.linkage == Linkage::Internal
                && f.name.as_ref() != "main"
                && !addr_taken.contains(f.name.as_ref())
        })
        .map(|f| f.name.to_string())
        .collect();

    // param_in[fn_name] = Some(vec of joined arg intervals) once at least one call is observed.
    let mut param_in: HashMap<String, Vec<Option<Interval>>> = HashMap::new();
    let mut ret_out: HashMap<String, Option<Interval>> = HashMap::new();

    // Non-closed functions start with TOP parameters.
    for f in &module.functions {
        if !closed_fns.contains(f.name.as_ref()) {
            let p_tops: Vec<Option<Interval>> = f
                .locals
                .iter()
                .filter(|l| l.is_param)
                .map(|l| match l.ty {
                    MirType::Int(sz, signed) => int_type_bounds(sz, signed),
                    _ => None,
                })
                .collect();
            param_in.insert(f.name.to_string(), p_tops);
        }
        if f.blocks.is_none() {
            let r_top = match f.sig.ret {
                MirType::Int(sz, signed) => int_type_bounds(sz, signed),
                _ => None,
            };
            ret_out.insert(f.name.to_string(), r_top);
        }
    }

    let mut converged = false;
    for _round in 0..8 {
        let mut next_param_in = param_in.clone();
        let mut next_ret_out = ret_out.clone();
        for f in &module.functions {
            if f.blocks.is_none() {
                continue;
            }
            let name = f.name.as_ref();
            let Some(p_ivs) = param_in.get(name) else {
                // Closed function not yet known reachable from any entry point.
                continue;
            };
            let summary = analyze_function_with(f, Some(p_ivs), &ret_out, false);
            if let Some(riv) = summary.ret_iv {
                let entry = next_ret_out.entry(name.to_string()).or_insert(None);
                *entry = Some(match *entry {
                    None => riv,
                    Some(cur) => cur.join(riv),
                });
            }
            for (callee, arg_ivs) in summary.calls {
                if !closed_fns.contains(&callee) {
                    continue;
                }
                match next_param_in.get_mut(&callee) {
                    None => {
                        next_param_in.insert(callee, arg_ivs);
                    }
                    Some(existing) => {
                        for (slot, aiv) in existing.iter_mut().zip(arg_ivs.into_iter()) {
                            *slot = match (*slot, aiv) {
                                (Some(a), Some(b)) => Some(a.join(b)),
                                (None, Some(b)) => Some(b),
                                (a, None) => a,
                            };
                        }
                    }
                }
            }
        }
        if next_param_in == param_in && next_ret_out == ret_out {
            converged = true;
            break;
        }
        param_in = next_param_in;
        ret_out = next_ret_out;
    }

    let mut out = HashMap::new();
    let empty_rets = HashMap::new();
    for f in &module.functions {
        if f.blocks.is_none() {
            continue;
        }
        let summary = if converged {
            let p_ovr = param_in.get(f.name.as_ref()).map(|v| v.as_slice());
            analyze_function_with(f, p_ovr, &ret_out, true)
        } else {
            analyze_function_with(f, None, &empty_rets, true)
        };
        out.insert(f.name.to_string(), summary.safe_ops);
    }
    out
}
