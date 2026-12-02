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

/// Module-wide proven-safe integer arithmetic and vector bounds facts.
#[derive(Debug, Default)]
pub(super) struct ModuleRangeInfo {
    /// `fn_name -> (block_id, stmt_idx) -> SafeOp`
    pub(super) safe_ops: HashMap<String, HashMap<(u32, usize), SafeOp>>,
    /// `fn_name -> set of (block_id, stmt_idx)` where Vec `IndexAccess`/`IndexStore` is proven `0 <= idx < len`.
    pub(super) safe_vec_stmts: HashMap<String, HashSet<(u32, usize)>>,
    /// `fn_name -> set of block_id` where `build_hvec_get_*`/`build_hvec_set_*` Call is proven `0 <= idx < len`.
    pub(super) safe_vec_calls: HashMap<String, HashSet<u32>>,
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
    /// Conjunction of `(local_id, interval)` refinements, `a <= b` pairs, `nonzero` locals,
    /// and `not_both_zero` pairs.
    Refine {
        ivs: Vec<(LocalId, Interval)>,
        le_pairs: Vec<(LocalId, LocalId)>,
        nonzero: Vec<LocalId>,
        not_both_zero: Vec<(LocalId, LocalId)>,
    },
}

impl BoolFact {
    fn top() -> Self {
        Self::Refine {
            ivs: Vec::new(),
            le_pairs: Vec::new(),
            nonzero: Vec::new(),
            not_both_zero: Vec::new(),
        }
    }

    fn is_top(&self) -> bool {
        matches!(
            self,
            Self::Refine {
                ivs,
                le_pairs,
                nonzero,
                not_both_zero,
            } if ivs.is_empty() && le_pairs.is_empty() && nonzero.is_empty() && not_both_zero.is_empty()
        )
    }

    fn join(a: &Self, b: &Self) -> Self {
        match (a, b) {
            (Self::Impossible, other) | (other, Self::Impossible) => other.clone(),
            (
                Self::Refine {
                    ivs: ra,
                    le_pairs: la,
                    nonzero: na,
                    not_both_zero: nbza,
                },
                Self::Refine {
                    ivs: rb,
                    le_pairs: lb,
                    nonzero: nb,
                    not_both_zero: nbzb,
                },
            ) => {
                let mut ivs = Vec::new();
                for (id, iva) in ra {
                    if let Some((_, ivb)) = rb.iter().find(|(bid, _)| bid == id) {
                        ivs.push((*id, iva.join(*ivb)));
                    }
                }
                let mut le_pairs = Vec::new();
                for p in la {
                    if lb.contains(p) {
                        le_pairs.push(*p);
                    }
                }
                let mut nonzero = Vec::new();
                for id in na {
                    if nb.contains(id) {
                        nonzero.push(*id);
                    }
                }
                let mut not_both_zero = Vec::new();
                for &p in nbza {
                    if nbzb.contains(&p) || nb.contains(&p.0) || nb.contains(&p.1) {
                        not_both_zero.push(p);
                    }
                }
                for &p in nbzb {
                    if na.contains(&p.0) || na.contains(&p.1) {
                        not_both_zero.push(p);
                    }
                }
                for &x in na {
                    for &y in nb {
                        if x != y {
                            not_both_zero.push(canonical_pair(x, y));
                        }
                    }
                }
                not_both_zero.sort_by_key(|&(x, y)| (x.0, y.0));
                not_both_zero.dedup();
                Self::Refine {
                    ivs,
                    le_pairs,
                    nonzero,
                    not_both_zero,
                }
            }
        }
    }
}

fn canonical_pair(a: LocalId, b: LocalId) -> (LocalId, LocalId) {
    if a.0 <= b.0 {
        (a, b)
    } else {
        (b, a)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    /// Interval per local (`None` for non-integer or unmodeled locals).
    vars: Vec<Option<Interval>>,
    /// For boolean locals: `(when_true, when_false)` refinement facts.
    bools: HashMap<LocalId, (BoolFact, BoolFact)>,
    /// Relational `a <= b` pairs known to hold at this program point.
    le_pairs: Vec<(LocalId, LocalId)>,
    /// Locals known to be `!= 0` (even when their interval spans 0).
    nonzero: Vec<LocalId>,
    /// Canonical pairs `(a, b)` known to satisfy `!(a == 0 && b == 0)`.
    not_both_zero: Vec<(LocalId, LocalId)>,
    /// Locals defined as `src << k` (with `src >= 0`), for exact `(src << k) / rhs` bounds.
    shift_src: HashMap<LocalId, (LocalId, u32)>,
    /// Locals defined as `num / den`, for the AM-GM lemma `den + (num / den) >= 2` when `num >= 1, den >= 1`.
    div_src: HashMap<LocalId, (LocalId, LocalId)>,
    /// Locals known to have the same zero-ness as `src` (e.g. `ax = abs(x)`).
    zero_equiv: HashMap<LocalId, LocalId>,
    /// Exact copy alias: `dest = src` (value-identical).
    copy_of: HashMap<LocalId, LocalId>,
}

impl State {
    fn is_nonzero(&self, id: LocalId) -> bool {
        if self.nonzero.contains(&id) {
            return true;
        }
        matches!(self.vars.get(id.0 as usize), Some(Some(iv)) if iv.lo > 0 || iv.hi < 0)
    }

    fn clear_local_rels(&mut self, id: LocalId) {
        self.le_pairs.retain(|&(a, b)| a != id && b != id);
        self.nonzero.retain(|&x| x != id);
        self.not_both_zero.retain(|&(a, b)| a != id && b != id);
        self.shift_src.retain(|&k, (src, _)| k != id && *src != id);
        self.div_src
            .retain(|&k, (n, d)| k != id && *n != id && *d != id);
        self.zero_equiv.retain(|&k, src| k != id && *src != id);
        self.copy_of.retain(|&k, src| k != id && *src != id);
    }

    fn join_with(
        &mut self,
        other: &Self,
        widen: bool,
        tops: &[Option<Interval>],
        thresholds: &[i128],
        loop_clamps: &HashMap<LocalId, Interval>,
    ) -> bool {
        let mut changed = false;
        let self_prev = self.clone();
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
                                // Threshold widening: jump to largest threshold <= next.lo (and >= top.lo).
                                let idx = thresholds.partition_point(|&t| t <= next.lo);
                                if idx > 0 && thresholds[idx - 1] >= top.lo {
                                    next.lo = thresholds[idx - 1];
                                } else {
                                    next.lo = top.lo;
                                }
                            }
                            if next.hi > cur.hi {
                                // Threshold widening: jump to smallest threshold >= next.hi (and <= top.hi).
                                let idx = thresholds.partition_point(|&t| t < next.hi);
                                if idx < thresholds.len() && thresholds[idx] <= top.hi {
                                    next.hi = thresholds[idx];
                                } else {
                                    next.hi = top.hi;
                                }
                            }
                        }
                    }
                    if let Some(&clamp_iv) = loop_clamps.get(&LocalId(i as u32)) {
                        next = next.clamp(clamp_iv);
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
                if !jt.is_top() || !jf.is_top() {
                    next_bools.insert(*k, (jt, jf));
                }
            }
        }
        if next_bools != self.bools {
            self.bools = next_bools;
            changed = true;
        }
        // Join le_pairs by intersection.
        let mut next_le: Vec<(LocalId, LocalId)> = self
            .le_pairs
            .iter()
            .copied()
            .filter(|p| other.le_pairs.contains(p))
            .collect();
        next_le.sort_by_key(|&(a, b)| (a.0, b.0));
        next_le.dedup();
        if next_le != self.le_pairs {
            self.le_pairs = next_le;
            changed = true;
        }
        // Join nonzero by intersection (check both explicit nonzero and interval-nonzero).
        let mut next_nz: Vec<LocalId> = self_prev
            .nonzero
            .iter()
            .copied()
            .filter(|&id| other.is_nonzero(id))
            .collect();
        next_nz.sort_by_key(|x| x.0);
        next_nz.dedup();
        if next_nz != self.nonzero {
            self.nonzero = next_nz;
            changed = true;
        }
        // Join not_both_zero: keep pairs valid on both sides, PLUS discover new pairs when
        // one side has `a != 0` and the other has `b != 0` (e.g. `!(x == 0 && y == 0)`).
        let mut next_nbz: Vec<(LocalId, LocalId)> = Vec::new();
        for &p in &self_prev.not_both_zero {
            if other.not_both_zero.contains(&p) || other.is_nonzero(p.0) || other.is_nonzero(p.1) {
                next_nbz.push(p);
            }
        }
        for &p in &other.not_both_zero {
            if self_prev.is_nonzero(p.0) || self_prev.is_nonzero(p.1) {
                next_nbz.push(p);
            }
        }
        // Pair explicit nonzero locals from self_prev with explicit nonzero locals from other.
        for &a in &self_prev.nonzero {
            for &b in &other.nonzero {
                if a != b {
                    next_nbz.push(canonical_pair(a, b));
                }
            }
        }
        next_nbz.sort_by_key(|&(a, b)| (a.0, b.0));
        next_nbz.dedup();
        next_nbz.truncate(16);
        if next_nbz != self.not_both_zero {
            self.not_both_zero = next_nbz;
            changed = true;
        }
        // Join shift_src by equality.
        let mut next_shift = HashMap::new();
        for (&k, &v) in &self.shift_src {
            if other.shift_src.get(&k) == Some(&v) {
                next_shift.insert(k, v);
            }
        }
        if next_shift != self.shift_src {
            self.shift_src = next_shift;
            changed = true;
        }
        // Join div_src by equality.
        let mut next_div = HashMap::new();
        for (&k, &v) in &self.div_src {
            if other.div_src.get(&k) == Some(&v) {
                next_div.insert(k, v);
            }
        }
        if next_div != self.div_src {
            self.div_src = next_div;
            changed = true;
        }
        // Join zero_equiv by equality.
        let mut next_ze = HashMap::new();
        for (&k, &v) in &self.zero_equiv {
            if other.zero_equiv.get(&k) == Some(&v) {
                next_ze.insert(k, v);
            }
        }
        if next_ze != self.zero_equiv {
            self.zero_equiv = next_ze;
            changed = true;
        }
        // Join copy_of by equality.
        let mut next_copy = HashMap::new();
        for (&k, &v) in &self.copy_of {
            if other.copy_of.get(&k) == Some(&v) {
                next_copy.insert(k, v);
            }
        }
        if next_copy != self.copy_of {
            self.copy_of = next_copy;
            changed = true;
        }
        changed
    }

    fn apply_fact(&mut self, fact: &BoolFact, escaped: &HashSet<LocalId>) -> bool {
        match fact {
            BoolFact::Impossible => false,
            BoolFact::Refine {
                ivs,
                le_pairs,
                nonzero,
                not_both_zero,
            } => {
                for &(a, b) in not_both_zero {
                    if !escaped.contains(&a) && !escaped.contains(&b) {
                        let p = canonical_pair(a, b);
                        if !self.not_both_zero.contains(&p) {
                            self.not_both_zero.push(p);
                        }
                    }
                }
                for (id, iv) in ivs {
                    if escaped.contains(id) {
                        continue;
                    }
                    if let Some(Some(cur)) = self.vars.get_mut(id.0 as usize) {
                        match cur.intersect(*iv) {
                            Some(mut narrowed) => {
                                if self.nonzero.contains(id) {
                                    if narrowed.lo == 0 && narrowed.hi == 0 {
                                        return false;
                                    }
                                    if narrowed.lo == 0 {
                                        narrowed.lo = 1;
                                    } else if narrowed.hi == 0 {
                                        narrowed.hi = -1;
                                    }
                                    if narrowed.lo > narrowed.hi {
                                        return false;
                                    }
                                }
                                *cur = narrowed;
                            }
                            None => return false,
                        }
                    }
                }
                for &id in nonzero {
                    if !escaped.contains(&id) {
                        if let Some(Some(cur)) = self.vars.get_mut(id.0 as usize) {
                            if cur.lo == 0 && cur.hi == 0 {
                                return false;
                            }
                            if cur.lo == 0 {
                                cur.lo = 1;
                            } else if cur.hi == 0 {
                                cur.hi = -1;
                            }
                        }
                        if !self.nonzero.contains(&id) {
                            self.nonzero.push(id);
                        }
                    }
                }
                for &(a, b) in le_pairs {
                    if !escaped.contains(&a) && !escaped.contains(&b) {
                        if !self.le_pairs.contains(&(a, b)) {
                            self.le_pairs.push((a, b));
                        }
                        // If a >= 0, a <= b, and !(a == 0 && b == 0), then b >= 1!
                        let a_ge_0 =
                            matches!(self.vars.get(a.0 as usize), Some(Some(iv)) if iv.lo >= 0);
                        if a_ge_0 {
                            let a_root = self.zero_equiv.get(&a).copied().unwrap_or(a);
                            let b_root = self.zero_equiv.get(&b).copied().unwrap_or(b);
                            let p1 = canonical_pair(a, b);
                            let p2 = canonical_pair(a_root, b_root);
                            if self.not_both_zero.contains(&p1) || self.not_both_zero.contains(&p2)
                            {
                                if let Some(Some(cur_b)) = self.vars.get_mut(b.0 as usize) {
                                    match cur_b.intersect(Interval {
                                        lo: 1,
                                        hi: i128::MAX,
                                    }) {
                                        Some(narrowed) => *cur_b = narrowed,
                                        None => return false,
                                    }
                                }
                            }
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
    let mut t_le = Vec::new();
    let mut f_le = Vec::new();
    let mut t_nz = Vec::new();
    let mut f_nz = Vec::new();

    let push_ref = |refs: &mut Vec<(LocalId, Interval)>, id: LocalId, iv: Interval| {
        if !escaped.contains(&id) {
            if let Some(Some(cur)) = state.vars.get(id.0 as usize) {
                if let Some(narrowed) = cur.intersect(iv) {
                    refs.push((id, narrowed));
                }
            }
        }
    };

    if let (MirValue::Local(lid), MirValue::Local(rid)) = (left, right) {
        if !escaped.contains(lid) && !escaped.contains(rid) {
            match op {
                BinOp::Le | BinOp::Lt => {
                    t_le.push((*lid, *rid));
                    f_le.push((*rid, *lid));
                }
                BinOp::Ge | BinOp::Gt => {
                    t_le.push((*rid, *lid));
                    f_le.push((*lid, *rid));
                }
                _ => {}
            }
        }
    }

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
                if rv.lo == 0 && rv.hi == 0 && !escaped.contains(lid) {
                    f_nz.push(*lid);
                }
            }
            BinOp::Ne => {
                push_ref(&mut f_refs, *lid, rv);
                if rv.lo == 0 && rv.hi == 0 && !escaped.contains(lid) {
                    t_nz.push(*lid);
                }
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
                if lv.lo == 0 && lv.hi == 0 && !escaped.contains(rid) {
                    f_nz.push(*rid);
                }
            }
            BinOp::Ne => {
                push_ref(&mut f_refs, *rid, lv);
                if lv.lo == 0 && lv.hi == 0 && !escaped.contains(rid) {
                    t_nz.push(*rid);
                }
            }
            _ => {}
        }
    }

    (
        BoolFact::Refine {
            ivs: t_refs,
            le_pairs: t_le,
            nonzero: t_nz,
            not_both_zero: Vec::new(),
        },
        BoolFact::Refine {
            ivs: f_refs,
            le_pairs: f_le,
            nonzero: f_nz,
            not_both_zero: Vec::new(),
        },
    )
}

fn vec_elem_int_bounds(ty: &MirType) -> Option<Interval> {
    match ty {
        MirType::Vec(elem) => match elem.as_ref() {
            MirType::Int(sz, signed) => int_type_bounds(*sz, *signed),
            _ => None,
        },
        MirType::Ptr(inner) => match inner.as_ref() {
            MirType::Vec(elem) => match elem.as_ref() {
                MirType::Int(sz, signed) => int_type_bounds(*sz, *signed),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

fn resolve_vec_root(mut id: LocalId, vec_aliases: &HashMap<LocalId, LocalId>) -> LocalId {
    let mut hops = 0;
    while let Some(&next) = vec_aliases.get(&id) {
        if next == id || hops > 16 {
            break;
        }
        id = next;
        hops += 1;
    }
    id
}

fn step_stmt(
    stmt: &MirStmtKind,
    state: &mut State,
    func: &MirFunction,
    tops: &[Option<Interval>],
    escaped: &HashSet<LocalId>,
    vec_aliases: &HashMap<LocalId, LocalId>,
    vec_elems: &mut HashMap<LocalId, Option<Interval>>,
    record: Option<&mut Option<SafeOp>>,
) {
    if let MirStmtKind::IndexStore { base, value, .. } = stmt {
        if let MirValue::Local(vid) = base {
            let root = resolve_vec_root(*vid, vec_aliases);
            if let Some(elem_top) = func
                .locals
                .get(root.0 as usize)
                .and_then(|l| vec_elem_int_bounds(&l.ty))
            {
                let val_iv = match value {
                    MirRValue::Use(v) => eval_value(v, state, tops),
                    _ => None,
                }
                .unwrap_or(elem_top)
                .clamp(elem_top);
                let slot = vec_elems.entry(root).or_insert(None);
                *slot = Some(match *slot {
                    None => val_iv,
                    Some(cur) => cur.join(val_iv),
                });
            }
        }
        return;
    }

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
            MirRValue::Use(MirValue::Const(MirConst::Bool(false))) => (
                BoolFact::Impossible,
                BoolFact::Refine {
                    ivs: Vec::new(),
                    le_pairs: Vec::new(),
                    nonzero: state.nonzero.clone(),
                    not_both_zero: state.not_both_zero.clone(),
                },
            ),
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
        if !fact.0.is_top() || !fact.1.is_top() {
            state.bools.insert(*dest, fact);
        } else {
            state.bools.remove(dest);
        }
        return;
    }

    // Any write to an integer local invalidates boolean facts and relational facts mentioning it.
    state.bools.retain(|_, (t, f)| {
        let mentions = |bf: &BoolFact| match bf {
            BoolFact::Impossible => false,
            BoolFact::Refine {
                ivs,
                le_pairs,
                nonzero,
                not_both_zero,
            } => {
                ivs.iter().any(|(id, _)| id == dest)
                    || le_pairs.iter().any(|(a, b)| a == dest || b == dest)
                    || nonzero.iter().any(|id| id == dest)
                    || not_both_zero.iter().any(|(a, b)| a == dest || b == dest)
            }
        };
        !mentions(t) && !mentions(f)
    });

    // Save zero_equiv / shift_src info derived from RHS before clearing dest.
    let new_zero_equiv: Option<LocalId> = match value {
        MirRValue::Use(MirValue::Local(src)) if src != dest => {
            Some(state.zero_equiv.get(src).copied().unwrap_or(*src))
        }
        MirRValue::UnaryOp {
            op: UnaryOp::Neg,
            operand: MirValue::Local(src),
        } if src != dest => Some(state.zero_equiv.get(src).copied().unwrap_or(*src)),
        MirRValue::BinaryOp {
            op: BinOp::Sub,
            left: MirValue::Const(MirConst::Int(0, _)),
            right: MirValue::Local(src),
        } if src != dest => Some(state.zero_equiv.get(src).copied().unwrap_or(*src)),
        _ => None,
    };
    let new_shift_src: Option<(LocalId, u32)> = match value {
        MirRValue::BinaryOp {
            op: BinOp::Shl,
            left: MirValue::Local(src),
            right,
        } if src != dest => {
            let src_iv = eval_value(&MirValue::Local(*src), state, tops);
            let r_iv = eval_value(right, state, tops);
            if let (Some(siv), Some(riv)) = (src_iv, r_iv) {
                if siv.lo >= 0 && riv.lo == riv.hi && riv.lo >= 0 && riv.lo < 63 {
                    Some((*src, riv.lo as u32))
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    };

    let new_copy_of: Option<LocalId> = match value {
        MirRValue::Use(MirValue::Local(src)) if src != dest => {
            Some(state.copy_of.get(src).copied().unwrap_or(*src))
        }
        _ => None,
    };
    let new_div_src: Option<(LocalId, LocalId)> = match value {
        MirRValue::BinaryOp {
            op: BinOp::Div,
            left: MirValue::Local(num),
            right: MirValue::Local(den),
        } if num != dest && den != dest => Some((*num, *den)),
        _ => None,
    };

    state.clear_local_rels(*dest);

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
        MirRValue::IndexAccess { base, .. } => {
            let iv = if let MirValue::Local(vid) = base {
                let root = resolve_vec_root(*vid, vec_aliases);
                vec_elems
                    .get(&root)
                    .copied()
                    .flatten()
                    .unwrap_or(dest_top)
                    .clamp(dest_top)
            } else {
                dest_top
            };
            (iv, None)
        }
        MirRValue::BinaryOp { op, left, right } => {
            if let Some((sz, signed)) = preferred_int_ty(left, right, func) {
                if let (Some(bounds), Some(lv), Some(rv)) = (
                    int_type_bounds(sz, signed),
                    eval_value(left, state, tops),
                    eval_value(right, state, tops),
                ) {
                    let (mut res, safe) = eval_binop(*op, lv, rv, sz, signed, bounds);
                    // Exact squaring lower bound: for any integer `x`, `x * x >= 0`.
                    if matches!(op, BinOp::Mul) && left == right {
                        let sq_lo = if lv.lo <= 0 && lv.hi >= 0 {
                            0
                        } else {
                            let a = lv.lo.checked_mul(lv.lo).unwrap_or(0);
                            let b = lv.hi.checked_mul(lv.hi).unwrap_or(0);
                            a.min(b).max(0)
                        };
                        if res.lo < sq_lo && sq_lo <= res.hi {
                            res.lo = sq_lo;
                        }
                    }
                    // AM-GM integer lemma: for `den >= 1` and `num >= 1`, `den + (num / den) >= 2`
                    // (since `den == 1 => 1 + num >= 2` and `den >= 2 => den + 0 >= 2`),
                    // so Newton-Raphson `g = (g + n / g) / 2` preserves `g >= 1`!
                    if matches!(op, BinOp::Add) {
                        let check_amgm = |a: &MirValue, b: &MirValue| -> bool {
                            if let (MirValue::Local(aid), MirValue::Local(bid)) = (a, b) {
                                if let Some(&(num, den)) = state.div_src.get(bid) {
                                    if den == *aid {
                                        let n_pos = eval_value(&MirValue::Local(num), state, tops)
                                            .is_some_and(|iv| iv.lo >= 1);
                                        let d_pos = eval_value(&MirValue::Local(den), state, tops)
                                            .is_some_and(|iv| iv.lo >= 1);
                                        return n_pos && d_pos;
                                    }
                                }
                            }
                            false
                        };
                        if check_amgm(left, right) || check_amgm(right, left) {
                            if res.lo < 2 && res.hi >= 2 {
                                res.lo = 2;
                            }
                        }
                    }
                    // Relational refinement: if `(src << k) / rhs` where `0 <= src <= rhs` and `rhs > 0`,
                    // then `0 <= (src << k) / rhs <= (1 << k)`.
                    if matches!(op, BinOp::Div) && rv.lo > 0 && lv.lo >= 0 {
                        if let (MirValue::Local(lid), MirValue::Local(rid)) = (left, right) {
                            if let Some(&(src, k)) = state.shift_src.get(lid) {
                                let src_root = state.copy_of.get(&src).copied().unwrap_or(src);
                                let rid_root = state.copy_of.get(rid).copied().unwrap_or(*rid);
                                let is_le = state.le_pairs.iter().any(|&(a, b)| {
                                    let ar = state.copy_of.get(&a).copied().unwrap_or(a);
                                    let br = state.copy_of.get(&b).copied().unwrap_or(b);
                                    (a == src || ar == src_root) && (b == *rid || br == rid_root)
                                });
                                if is_le && k < 62 {
                                    let rel_hi = 1i128 << k;
                                    if let Some(tight) =
                                        res.intersect(Interval { lo: 0, hi: rel_hi })
                                    {
                                        res = tight;
                                    }
                                }
                            }
                        }
                    }
                    (res, safe)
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
    if let Some(ze) = new_zero_equiv {
        state.zero_equiv.insert(*dest, ze);
    }
    if let Some(ss) = new_shift_src {
        state.shift_src.insert(*dest, ss);
    }
    if let Some(ds) = new_div_src {
        state.div_src.insert(*dest, ds);
    }
    if let Some(co) = new_copy_of {
        state.copy_of.insert(*dest, co);
    }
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

/// Collect sorted unique threshold constants from integer literals in `func`
/// for sound threshold widening (Cousot & Cousot).
fn collect_thresholds(func: &MirFunction) -> Vec<i128> {
    let mut ts: Vec<i128> = vec![-1, 0, 1];
    let mut push_val = |v: &MirValue| match v {
        MirValue::Const(MirConst::Int(c, _)) => {
            ts.push(*c);
            if let Some(m) = c.checked_sub(1) {
                ts.push(m);
            }
            if let Some(p) = c.checked_add(1) {
                ts.push(p);
            }
        }
        MirValue::Const(MirConst::Uint(c, _)) => {
            if let Ok(ci) = i128::try_from(*c) {
                ts.push(ci);
                if let Some(m) = ci.checked_sub(1) {
                    ts.push(m);
                }
                if let Some(p) = ci.checked_add(1) {
                    ts.push(p);
                }
            }
        }
        _ => {}
    };
    if let Some(blocks) = &func.blocks {
        for block in blocks {
            for stmt in &block.stmts {
                if let MirStmtKind::Assign { value, .. } = &stmt.kind {
                    match value {
                        MirRValue::Use(v) => push_val(v),
                        MirRValue::BinaryOp { left, right, .. } => {
                            push_val(left);
                            push_val(right);
                        }
                        MirRValue::UnaryOp { operand, .. } => push_val(operand),
                        MirRValue::Cast { value: v, .. } => push_val(v),
                        _ => {}
                    }
                }
            }
            if let Some(MirTerminator::Call { args, .. }) = &block.terminator {
                for a in args {
                    push_val(a);
                }
            }
        }
    }
    ts.sort_unstable();
    ts.dedup();
    ts
}

/// Map vector-typed or vector-pointer locals back to their single originating vector local
/// (e.g. `_14 = (*a)` -> `_14 -> a`, `_40 = &poly` -> `_40 -> poly`, `_23 = _14` -> `_23 -> a`).
fn collect_vec_aliases(func: &MirFunction) -> HashMap<LocalId, LocalId> {
    let mut direct: HashMap<LocalId, LocalId> = HashMap::new();
    let mut poisoned: HashSet<LocalId> = HashSet::new();
    let Some(blocks) = &func.blocks else {
        return direct;
    };
    for block in blocks {
        for stmt in &block.stmts {
            if let MirStmtKind::Assign { dest, value } = &stmt.kind {
                let is_vec_like = func.locals.get(dest.0 as usize).is_some_and(|l| {
                    matches!(l.ty, MirType::Vec(_))
                        || matches!(&l.ty, MirType::Ptr(inner) if matches!(inner.as_ref(), MirType::Vec(_)))
                });
                if !is_vec_like {
                    continue;
                }
                let src_opt = match value {
                    MirRValue::Deref {
                        ptr: MirValue::Local(p),
                        ..
                    }
                    | MirRValue::Use(MirValue::Local(p)) => Some(*p),
                    MirRValue::Ref { place, .. } | MirRValue::AddressOf { place, .. }
                        if place.projections.is_empty() =>
                    {
                        Some(place.local)
                    }
                    _ => None,
                };
                match src_opt {
                    Some(src) if src != *dest => {
                        if direct.insert(*dest, src).is_some_and(|old| old != src) {
                            poisoned.insert(*dest);
                        }
                    }
                    _ => {
                        poisoned.insert(*dest);
                    }
                }
            }
        }
    }
    for id in poisoned {
        direct.remove(&id);
    }
    direct
}

/// Compute sound upper/lower clamps for monotonic loop counters and bounded loop accumulators.
///
/// For each single-backedge natural loop `L(H)` with a proven induction variable `iv`
/// (`iv` initialized to constant `iv0`, incremented by `iv = iv + step` with `step >= 1`
/// on the loop body, guarded at `H` by `iv < limit` or `iv <= limit` with known upper bound
/// `limit_hi`, so max trip count `T = ceil((limit_hi - iv0) / step)`):
/// Any non-escaped integer local `acc` initialized to a constant `c0` outside `L(H)` and
/// modified ONLY inside `L(H)` (and not inside any nested inner loop) by `acc = acc + d`
/// or `acc = acc - d` (where each `d` has a known bounded interval `[d_lo, d_hi]`) is
/// mathematically guaranteed to stay within `[c0 + T * neg_sum, c0 + T * pos_sum]`.
#[allow(clippy::too_many_arguments)]
fn compute_loop_clamps(
    func: &MirFunction,
    blocks: &[MirBlock],
    block_index: &HashMap<u32, usize>,
    backedges: &HashSet<(usize, usize)>,
    entry_vars: &[Option<Interval>],
    vec_aliases: &HashMap<LocalId, LocalId>,
    vec_elems: &HashMap<LocalId, Option<Interval>>,
    tops: &[Option<Interval>],
    escaped: &HashSet<LocalId>,
) -> HashMap<LocalId, Interval> {
    let mut clamps: HashMap<LocalId, Interval> = HashMap::new();
    let n = blocks.len();
    if n == 0 || backedges.is_empty() {
        return clamps;
    }

    // Build predecessor lists.
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (bi, b) in blocks.iter().enumerate() {
        let mut add = |id: u32| {
            if let Some(&ti) = block_index.get(&id) {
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

    // Collect constant assignments per local across blocks (for simple constant propagation of limits/inits).
    let mut single_const_assign: HashMap<LocalId, Option<i128>> = HashMap::new();
    for b in blocks {
        for st in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                let cval = match value {
                    MirRValue::Use(MirValue::Const(MirConst::Int(v, _))) => Some(*v),
                    MirRValue::Use(MirValue::Const(MirConst::Uint(v, _))) => {
                        i128::try_from(*v).ok()
                    }
                    _ => None,
                };
                match single_const_assign.get_mut(dest) {
                    None => {
                        single_const_assign.insert(*dest, cval);
                    }
                    Some(slot) => {
                        if *slot != cval {
                            *slot = None;
                        }
                    }
                }
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
            single_const_assign.insert(*d, None);
        }
    }

    let const_or_param_hi = |v: &MirValue| -> Option<i128> {
        match v {
            MirValue::Const(MirConst::Int(c, _)) => Some(*c),
            MirValue::Const(MirConst::Uint(c, _)) => i128::try_from(*c).ok(),
            MirValue::Local(id) => {
                if let Some(Some(c)) = single_const_assign.get(id) {
                    return Some(*c);
                }
                if func.locals.get(id.0 as usize).is_some_and(|l| l.is_param) {
                    return entry_vars
                        .get(id.0 as usize)
                        .copied()
                        .flatten()
                        .map(|iv| iv.hi);
                }
                None
            }
            _ => None,
        }
    };

    // Group backedges by header.
    let mut header_backs: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(src, hdr) in backedges {
        header_backs.entry(hdr).or_default().push(src);
    }

    // Compute natural loop body for each header.
    let mut natural_loops: HashMap<usize, HashSet<usize>> = HashMap::new();
    for (&hdr, srcs) in &header_backs {
        let mut body: HashSet<usize> = HashSet::new();
        body.insert(hdr);
        let mut stack = Vec::new();
        for &s in srcs {
            if body.insert(s) {
                stack.push(s);
            }
        }
        while let Some(u) = stack.pop() {
            for &p in &preds[u] {
                if body.insert(p) {
                    stack.push(p);
                }
            }
        }
        natural_loops.insert(hdr, body);
    }

    // Helper: find constant init of `var` right before entering `hdr` (all non-loop preds, or single init outside loop).
    let find_init_before_loop = |var: LocalId, hdr: usize, body: &HashSet<usize>| -> Option<i128> {
        // Case 1: every non-loop predecessor of `hdr` directly assigns `var = const`.
        let non_loop_preds: Vec<usize> = preds[hdr]
            .iter()
            .copied()
            .filter(|p| !body.contains(p))
            .collect();
        if !non_loop_preds.is_empty() {
            let mut init_val: Option<i128> = None;
            let mut all_ok = true;
            for &p in &non_loop_preds {
                let mut last_c: Option<i128> = None;
                for st in &blocks[p].stmts {
                    if let MirStmtKind::Assign { dest, value } = &st.kind {
                        if *dest == var {
                            last_c = match value {
                                MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => Some(*c),
                                MirRValue::Use(MirValue::Const(MirConst::Uint(c, _))) => {
                                    i128::try_from(*c).ok()
                                }
                                _ => None,
                            };
                        }
                    }
                }
                if let Some(c) = last_c {
                    match init_val {
                        None => init_val = Some(c),
                        Some(prev) if prev != c => {
                            all_ok = false;
                            break;
                        }
                        _ => {}
                    }
                } else {
                    all_ok = false;
                    break;
                }
            }
            if all_ok {
                if let Some(c) = init_val {
                    return Some(c);
                }
            }
        }
        // Case 2: `var` is assigned ONLY ONCE outside `body`, in block 0 (or non-loop block), to a constant.
        let mut outside_c: Option<i128> = None;
        let mut outside_assigns = 0usize;
        for (bi, b) in blocks.iter().enumerate() {
            if body.contains(&bi) {
                continue;
            }
            for st in &b.stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if *dest == var {
                        outside_assigns += 1;
                        outside_c = match value {
                            MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => Some(*c),
                            MirRValue::Use(MirValue::Const(MirConst::Uint(c, _))) => {
                                i128::try_from(*c).ok()
                            }
                            _ => None,
                        };
                    }
                }
            }
            if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
                if *d == var {
                    return None;
                }
            }
        }
        if outside_assigns == 1 {
            outside_c
        } else {
            None
        }
    };

    for (&hdr, srcs) in &header_backs {
        if srcs.len() != 1 {
            continue;
        }
        let back_src = srcs[0];
        let Some(body) = natural_loops.get(&hdr) else {
            continue;
        };

        // Check header guard: `cond = (iv < limit)` or `cond = (iv <= limit)` in `hdr`.
        let Some(MirTerminator::If {
            cond: MirValue::Local(cond_id),
            then_block,
            else_block,
        }) = &blocks[hdr].terminator
        else {
            continue;
        };
        let then_in = block_index
            .get(&then_block.0)
            .is_some_and(|ti| body.contains(ti));
        let else_in = block_index
            .get(&else_block.0)
            .is_some_and(|ti| body.contains(ti));
        if !(then_in && !else_in) {
            continue;
        }
        let mut guard: Option<(LocalId, BinOp, i128)> = None;
        for st in &blocks[hdr].stmts {
            if let MirStmtKind::Assign {
                dest,
                value:
                    MirRValue::BinaryOp {
                        op: op @ (BinOp::Lt | BinOp::Le),
                        left: MirValue::Local(iv),
                        right,
                    },
            } = &st.kind
            {
                if dest == cond_id && !escaped.contains(iv) {
                    if let Some(lim_hi) = const_or_param_hi(right) {
                        guard = Some((*iv, *op, lim_hi));
                    }
                }
            }
        }
        let Some((iv, guard_op, lim_hi)) = guard else {
            continue;
        };
        let Some(iv0) = find_init_before_loop(iv, hdr, body) else {
            continue;
        };
        // Verify `iv` is incremented by a positive constant `step` in `back_src` and nowhere else in `body`.
        let mut iv_step: Option<i128> = None;
        let mut iv_ok = true;
        for &bi in body {
            let b = &blocks[bi];
            // Track temp `t = iv + c` within this block.
            let mut iv_add_tmp: HashMap<LocalId, i128> = HashMap::new();
            for st in &b.stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if let MirRValue::BinaryOp {
                        op: BinOp::Add,
                        left: MirValue::Local(l),
                        right: MirValue::Const(MirConst::Int(c, _)),
                    } = value
                    {
                        if *l == iv && *c > 0 {
                            iv_add_tmp.insert(*dest, *c);
                        }
                    }
                    if *dest == iv {
                        if bi != back_src {
                            iv_ok = false;
                            break;
                        }
                        let step = match value {
                            MirRValue::Use(MirValue::Local(t)) => iv_add_tmp.get(t).copied(),
                            MirRValue::BinaryOp {
                                op: BinOp::Add,
                                left: MirValue::Local(l),
                                right: MirValue::Const(MirConst::Int(c, _)),
                            } if *l == iv && *c > 0 => Some(*c),
                            _ => None,
                        };
                        if let Some(s) = step {
                            if iv_step.is_some() {
                                iv_ok = false;
                                break;
                            }
                            iv_step = Some(s);
                        } else {
                            iv_ok = false;
                            break;
                        }
                    }
                }
            }
            if !iv_ok {
                break;
            }
        }
        let Some(step) = iv_step else {
            continue;
        };
        if !iv_ok || step <= 0 {
            continue;
        }
        let span = match guard_op {
            BinOp::Lt => lim_hi.saturating_sub(iv0),
            BinOp::Le => lim_hi.saturating_sub(iv0).saturating_add(1),
            _ => continue,
        };
        let max_trips = if span <= 0 {
            0
        } else {
            (span.saturating_add(step - 1)) / step
        };

        // Identify blocks in `body` that belong to a strictly nested inner loop.
        let mut inner_blocks: HashSet<usize> = HashSet::new();
        for (&other_hdr, other_body) in &natural_loops {
            if other_hdr != hdr && body.contains(&other_hdr) {
                for &ob in other_body {
                    inner_blocks.insert(ob);
                }
            }
        }

        // Find candidate accumulators updated inside `body` (outside `inner_blocks`).
        // Pre-scan which locals receive values from `build_hvec_get_*` or `Index` in `body`.
        let mut temp_iv: HashMap<LocalId, Interval> = HashMap::new();
        for &bi in body {
            if let Some(MirTerminator::Call {
                func: callee,
                args,
                dest: Some(d),
                ..
            }) = &blocks[bi].terminator
            {
                if let Some(name) = callee_fn_name(callee) {
                    if name.starts_with("build_hvec_get_") {
                        if let Some(MirValue::Local(vid)) = args.first() {
                            let root = resolve_vec_root(*vid, vec_aliases);
                            if let Some(Some(eiv)) = vec_elems.get(&root) {
                                temp_iv.insert(*d, *eiv);
                            }
                        }
                    }
                }
            }
            for st in &blocks[bi].stmts {
                if let MirStmtKind::Assign {
                    dest,
                    value:
                        MirRValue::IndexAccess {
                            base: MirValue::Local(vid),
                            ..
                        },
                } = &st.kind
                {
                    let root = resolve_vec_root(*vid, vec_aliases);
                    if let Some(Some(eiv)) = vec_elems.get(&root) {
                        temp_iv.insert(*dest, *eiv);
                    }
                }
            }
        }

        // For each non-escaped integer local `acc != iv`, inspect all writes to `acc` in `body`.
        let mut writes_in_body: HashMap<LocalId, Vec<(usize, Option<Interval>)>> = HashMap::new();
        for &bi in body {
            let mut acc_delta_tmp: HashMap<LocalId, (LocalId, Interval)> = HashMap::new();
            for st in &blocks[bi].stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    // Check `tmp = acc + d` or `tmp = acc - d`.
                    if let MirRValue::BinaryOp {
                        op: op @ (BinOp::Add | BinOp::Sub),
                        left: MirValue::Local(l),
                        right,
                    } = value
                    {
                        let d_iv = match right {
                            MirValue::Const(MirConst::Int(c, _)) => Some(Interval::const_val(*c)),
                            MirValue::Const(MirConst::Uint(c, _)) => {
                                i128::try_from(*c).ok().map(Interval::const_val)
                            }
                            MirValue::Local(rid) => temp_iv.get(rid).copied(),
                            _ => None,
                        };
                        if let Some(div) = d_iv {
                            let signed_delta = if matches!(op, BinOp::Add) {
                                div
                            } else {
                                Interval {
                                    lo: -div.hi,
                                    hi: -div.lo,
                                }
                            };
                            acc_delta_tmp.insert(*dest, (*l, signed_delta));
                        }
                    }
                    if *dest != iv && !escaped.contains(dest) && tops[dest.0 as usize].is_some() {
                        let delta_opt = if inner_blocks.contains(&bi) {
                            None
                        } else {
                            match value {
                                MirRValue::Use(MirValue::Local(t)) => acc_delta_tmp
                                    .get(t)
                                    .and_then(
                                        |&(base, d)| if base == *dest { Some(d) } else { None },
                                    ),
                                MirRValue::BinaryOp {
                                    op: op @ (BinOp::Add | BinOp::Sub),
                                    left: MirValue::Local(l),
                                    right,
                                } if l == dest => {
                                    let d_iv = match right {
                                        MirValue::Const(MirConst::Int(c, _)) => {
                                            Some(Interval::const_val(*c))
                                        }
                                        MirValue::Const(MirConst::Uint(c, _)) => {
                                            i128::try_from(*c).ok().map(Interval::const_val)
                                        }
                                        MirValue::Local(rid) => temp_iv.get(rid).copied(),
                                        _ => None,
                                    };
                                    d_iv.map(|div| {
                                        if matches!(op, BinOp::Add) {
                                            div
                                        } else {
                                            Interval {
                                                lo: -div.hi,
                                                hi: -div.lo,
                                            }
                                        }
                                    })
                                }
                                _ => None,
                            }
                        };
                        writes_in_body
                            .entry(*dest)
                            .or_default()
                            .push((bi, delta_opt));
                    }
                }
            }
            if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
                if *d != iv && tops[d.0 as usize].is_some() {
                    writes_in_body.entry(*d).or_default().push((bi, None));
                }
            }
        }

        for (acc, writes) in writes_in_body {
            if writes.iter().any(|(_, d)| d.is_none()) {
                continue;
            }
            let Some(c0) = find_init_before_loop(acc, hdr, body) else {
                continue;
            };
            let Some(top) = tops[acc.0 as usize] else {
                continue;
            };
            let mut neg_per_iter: i128 = 0;
            let mut pos_per_iter: i128 = 0;
            let mut overflowed = false;
            for (_, d_opt) in &writes {
                let d = d_opt.unwrap();
                if d.lo < 0 {
                    match neg_per_iter.checked_add(d.lo) {
                        Some(v) => neg_per_iter = v,
                        None => {
                            overflowed = true;
                            break;
                        }
                    }
                }
                if d.hi > 0 {
                    match pos_per_iter.checked_add(d.hi) {
                        Some(v) => pos_per_iter = v,
                        None => {
                            overflowed = true;
                            break;
                        }
                    }
                }
            }
            if overflowed {
                continue;
            }
            if let (Some(min_delta), Some(max_delta)) = (
                neg_per_iter.checked_mul(max_trips),
                pos_per_iter.checked_mul(max_trips),
            ) {
                if let (Some(lo), Some(hi)) = (c0.checked_add(min_delta), c0.checked_add(max_delta))
                {
                    let bound = Interval { lo, hi }.clamp(top);
                    clamps
                        .entry(acc)
                        .and_modify(|cur| *cur = cur.join(bound))
                        .or_insert(bound);
                }
            }
        }
    }

    clamps
}

/// Compute sound per-block minimum lengths for non-shrinking `Vec` locals populated by
/// counted `0..N` push loops, plus incoming `vec_len_in` for `Vec` parameters.
///
/// Returns `block_idx -> HashMap<root_local, min_len>` where every entry `(v, n)` is
/// mathematically guaranteed to satisfy `v.len >= n` on every execution reaching that block.
fn compute_vec_min_lens(
    func: &MirFunction,
    blocks: &[MirBlock],
    block_index: &HashMap<u32, usize>,
    backedges: &HashSet<(usize, usize)>,
    vec_aliases: &HashMap<LocalId, LocalId>,
    vec_len_in: Option<&[Option<usize>]>,
    closed_fns: &HashSet<String>,
) -> Vec<HashMap<LocalId, usize>> {
    let n = blocks.len();
    let mut per_block: Vec<HashMap<LocalId, usize>> = vec![HashMap::new(); n];
    if n == 0 {
        return per_block;
    }

    // Determine which Vec root locals might be shrunk or reassigned.
    let mut may_shrink: HashSet<LocalId> = HashSet::new();
    for b in blocks {
        for st in &b.stmts {
            if let MirStmtKind::Assign { dest, .. } = &st.kind {
                if func
                    .locals
                    .get(dest.0 as usize)
                    .is_some_and(|l| matches!(l.ty, MirType::Vec(_)))
                {
                    // Reassignment of a Vec local (not from build_hvec_new_*) invalidates length tracking
                    // unless it's just a one-time init from a temp holding build_hvec_new_*.
                    // We allow `v = _tmp` where `_tmp` is a fresh build_hvec_new_*; check below.
                }
            }
        }
        if let Some(MirTerminator::Call {
            func: callee, args, ..
        }) = &b.terminator
        {
            let cname = callee_fn_name(callee);
            let safe_call = cname.is_some_and(|name| {
                name.starts_with("build_hvec_new_")
                    || name.starts_with("build_hvec_push_")
                    || name.starts_with("build_hvec_get_")
                    || name.starts_with("build_hvec_set_")
                    || name == "build_hvec_len"
                    || closed_fns.contains(name)
            });
            if !safe_call {
                for a in args {
                    if let MirValue::Local(vid) = a {
                        may_shrink.insert(resolve_vec_root(*vid, vec_aliases));
                    }
                }
            }
        }
    }

    // Seed all blocks with incoming Vec parameter min lengths (if non-shrinking).
    if let Some(v_lens) = vec_len_in {
        let mut p_idx = 0usize;
        for (li, local) in func.locals.iter().enumerate() {
            if local.is_param {
                let id = LocalId(li as u32);
                if vec_elem_int_bounds(&local.ty).is_some() && !may_shrink.contains(&id) {
                    if let Some(Some(min_l)) = v_lens.get(p_idx) {
                        if *min_l > 0 {
                            for m in &mut per_block {
                                m.insert(id, *min_l);
                            }
                        }
                    }
                }
                p_idx += 1;
            }
        }
    }

    // Build successor & predecessor lists.
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (bi, b) in blocks.iter().enumerate() {
        let mut add = |id: u32| {
            if let Some(&ti) = block_index.get(&id) {
                succs[bi].push(ti);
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

    // Constant single-assign lookup for loop limits like `rows = 256; total_bytes = _6;`.
    let mut single_const: HashMap<LocalId, Option<i128>> = HashMap::new();
    let mut single_copy: HashMap<LocalId, Option<LocalId>> = HashMap::new();
    for b in blocks {
        for st in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                let cval = match value {
                    MirRValue::Use(MirValue::Const(MirConst::Int(v, _))) => Some(*v),
                    MirRValue::Use(MirValue::Const(MirConst::Uint(v, _))) => {
                        i128::try_from(*v).ok()
                    }
                    _ => None,
                };
                match single_const.get_mut(dest) {
                    None => {
                        single_const.insert(*dest, cval);
                    }
                    Some(slot) => {
                        if *slot != cval {
                            *slot = None;
                        }
                    }
                }
                let copy_src = match value {
                    MirRValue::Use(MirValue::Local(src)) if src != dest => Some(*src),
                    _ => None,
                };
                match single_copy.get_mut(dest) {
                    None => {
                        single_copy.insert(*dest, copy_src);
                    }
                    Some(slot) => {
                        if *slot != copy_src {
                            *slot = None;
                        }
                    }
                }
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
            single_const.insert(*d, None);
            single_copy.insert(*d, None);
        }
    }
    for (dest, src_opt) in &single_copy {
        if let Some(src) = src_opt {
            if single_const.get(dest).copied().flatten().is_none() {
                if let Some(Some(c)) = single_const.get(src).copied() {
                    single_const.insert(*dest, Some(c));
                }
            }
        }
    }

    // Group backedges by header and check counted `for iv in 0..N` loops pushing to Vecs.
    let mut header_backs: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(src, hdr) in backedges {
        header_backs.entry(hdr).or_default().push(src);
    }

    for (&hdr, srcs) in &header_backs {
        if srcs.len() != 1 {
            continue;
        }
        let back_src = srcs[0];
        // Natural loop body.
        let mut body: HashSet<usize> = HashSet::new();
        body.insert(hdr);
        let mut stack = vec![back_src];
        body.insert(back_src);
        while let Some(u) = stack.pop() {
            for &p in &preds[u] {
                if body.insert(p) {
                    stack.push(p);
                }
            }
        }
        let Some(MirTerminator::If {
            cond: MirValue::Local(cond_id),
            then_block,
            else_block,
        }) = &blocks[hdr].terminator
        else {
            continue;
        };
        let Some(&then_idx) = block_index.get(&then_block.0) else {
            continue;
        };
        let Some(&else_idx) = block_index.get(&else_block.0) else {
            continue;
        };
        if !body.contains(&then_idx) || body.contains(&else_idx) {
            continue;
        }
        // Check `iv < limit` with constant `limit > 0`.
        let mut guard: Option<(LocalId, usize)> = None;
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
                    let lim = match right {
                        MirValue::Const(MirConst::Int(c, _)) if *c > 0 => usize::try_from(*c).ok(),
                        MirValue::Const(MirConst::Uint(c, _)) if *c > 0 => usize::try_from(*c).ok(),
                        MirValue::Local(rid) => single_const
                            .get(rid)
                            .copied()
                            .flatten()
                            .filter(|&c| c > 0)
                            .and_then(|c| usize::try_from(c).ok()),
                        _ => None,
                    };
                    if let Some(n_trips) = lim {
                        guard = Some((*iv, n_trips));
                    }
                }
            }
        }
        let Some((iv, n_trips)) = guard else {
            continue;
        };
        // Verify every non-loop predecessor of `hdr` initializes `iv = 0`.
        let non_loop_preds: Vec<usize> = preds[hdr]
            .iter()
            .copied()
            .filter(|p| !body.contains(p))
            .collect();
        if non_loop_preds.is_empty() {
            continue;
        }
        let iv_init_zero = non_loop_preds.iter().all(|&p| {
            let mut last_zero = false;
            for st in &blocks[p].stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if *dest == iv {
                        last_zero = matches!(
                            value,
                            MirRValue::Use(MirValue::Const(MirConst::Int(0, _)))
                                | MirRValue::Use(MirValue::Const(MirConst::Uint(0, _)))
                        );
                    }
                }
            }
            last_zero
        });
        if !iv_init_zero {
            continue;
        }
        // Verify `iv` is incremented by `1` in `back_src` and not modified elsewhere in `body`.
        let mut iv_step_ok = false;
        let mut iv_other_write = false;
        for &bi in &body {
            let mut add1_tmps: HashSet<LocalId> = HashSet::new();
            for st in &blocks[bi].stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if let MirRValue::BinaryOp {
                        op: BinOp::Add,
                        left: MirValue::Local(l),
                        right: MirValue::Const(MirConst::Int(1, _)),
                    } = value
                    {
                        if *l == iv {
                            add1_tmps.insert(*dest);
                        }
                    }
                    if *dest == iv {
                        if bi == back_src {
                            match value {
                                MirRValue::Use(MirValue::Local(t)) if add1_tmps.contains(t) => {
                                    iv_step_ok = true;
                                }
                                MirRValue::BinaryOp {
                                    op: BinOp::Add,
                                    left: MirValue::Local(l),
                                    right: MirValue::Const(MirConst::Int(1, _)),
                                } if *l == iv => {
                                    iv_step_ok = true;
                                }
                                _ => iv_other_write = true,
                            }
                        } else {
                            iv_other_write = true;
                        }
                    }
                }
            }
        }
        if !iv_step_ok || iv_other_write {
            continue;
        }

        // Find Vecs pushed unconditionally on every iteration of `L(H)`:
        // Check blocks `p_blk` in `body` that dominate `back_src` inside `body`
        // (i.e., `back_src` is NOT reachable from `then_idx` inside `body` without passing `p_blk`).
        let mut pushed_vecs: Vec<LocalId> = Vec::new();
        for &bi in &body {
            if let Some(MirTerminator::Call {
                func: callee, args, ..
            }) = &blocks[bi].terminator
            {
                if callee_fn_name(callee).is_some_and(|nm| nm.starts_with("build_hvec_push_")) {
                    if let Some(MirValue::Local(vid)) = args.first() {
                        let root = resolve_vec_root(*vid, vec_aliases);
                        if may_shrink.contains(&root) {
                            continue;
                        }
                        // Check `bi` dominates `back_src` starting from `then_idx` inside `body`.
                        let mut seen: HashSet<usize> = HashSet::new();
                        let mut q: VecDeque<usize> = VecDeque::new();
                        if then_idx != bi {
                            seen.insert(then_idx);
                            q.push_back(then_idx);
                        }
                        while let Some(u) = q.pop_front() {
                            if u == back_src {
                                break;
                            }
                            for &v in &succs[u] {
                                if v != bi && v != hdr && body.contains(&v) && seen.insert(v) {
                                    q.push_back(v);
                                }
                            }
                        }
                        if !seen.contains(&back_src) {
                            pushed_vecs.push(root);
                        }
                    }
                }
            }
        }
        if pushed_vecs.is_empty() {
            continue;
        }

        // Every block NOT reachable from `0` without passing through `else_idx` is dominated by `else_idx`!
        let mut reach_without_exit: HashSet<usize> = HashSet::new();
        let mut q: VecDeque<usize> = VecDeque::new();
        if else_idx != 0 {
            reach_without_exit.insert(0);
            q.push_back(0);
        }
        while let Some(u) = q.pop_front() {
            for &v in &succs[u] {
                if v != else_idx && reach_without_exit.insert(v) {
                    q.push_back(v);
                }
            }
        }
        for (bi, m) in per_block.iter_mut().enumerate() {
            if !reach_without_exit.contains(&bi) {
                for &root in &pushed_vecs {
                    m.entry(root)
                        .and_modify(|cur| *cur = (*cur).max(n_trips))
                        .or_insert(n_trips);
                }
            }
        }
    }

    per_block
}

struct FnSummary {
    safe_ops: HashMap<(u32, usize), SafeOp>,
    safe_vec_stmts: HashSet<(u32, usize)>,
    safe_vec_calls: HashSet<u32>,
    ret_iv: Option<Interval>,
    calls: Vec<(
        String,
        Vec<Option<Interval>>,
        Vec<Option<Interval>>,
        Vec<Option<usize>>,
    )>,
    /// Updated element ranges for Vec parameters (indexed by param position).
    vec_param_out: Vec<Option<Interval>>,
}

fn callee_fn_name(val: &MirValue) -> Option<&str> {
    match val {
        MirValue::Function(name) | MirValue::Global(name) => Some(name.as_ref()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn analyze_function_with(
    func: &MirFunction,
    param_override: Option<&[Option<Interval>]>,
    vec_param_in: Option<&[Option<Interval>]>,
    vec_len_in: Option<&[Option<usize>]>,
    ret_summaries: &HashMap<String, Option<Interval>>,
    vec_param_out_summaries: &HashMap<String, Vec<Option<Interval>>>,
    closed_fns: &HashSet<String>,
    leaf_fns: &HashMap<String, &MirFunction>,
    allow_unanalyzed_top: bool,
    collect_safe: bool,
) -> FnSummary {
    let mut safe_ops = HashMap::new();
    let mut safe_vec_stmts = HashSet::new();
    let mut safe_vec_calls = HashSet::new();
    let mut ret_iv: Option<Interval> = None;
    let mut calls: Vec<(
        String,
        Vec<Option<Interval>>,
        Vec<Option<Interval>>,
        Vec<Option<usize>>,
    )> = Vec::new();
    let param_count = func.locals.iter().filter(|l| l.is_param).count();
    let Some(blocks) = &func.blocks else {
        return FnSummary {
            safe_ops,
            safe_vec_stmts,
            safe_vec_calls,
            ret_iv,
            calls,
            vec_param_out: vec![None; param_count],
        };
    };
    if blocks.is_empty() {
        return FnSummary {
            safe_ops,
            safe_vec_stmts,
            safe_vec_calls,
            ret_iv,
            calls,
            vec_param_out: vec![None; param_count],
        };
    }

    let escaped = collect_escaped_locals(func);
    let mut thresholds = collect_thresholds(func);
    let vec_aliases = collect_vec_aliases(func);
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
    let vec_min_lens = compute_vec_min_lens(
        func,
        blocks,
        &block_index,
        &backedges,
        &vec_aliases,
        vec_len_in,
        closed_fns,
    );

    // Entry state: integer locals start at TOP, with optional sound parameter narrowing.
    let mut entry_vars = tops.clone();
    let mut vec_elems: HashMap<LocalId, Option<Interval>> = HashMap::new();
    {
        let mut p_idx = 0usize;
        for (li, local) in func.locals.iter().enumerate() {
            if local.is_param {
                if let Some(p_ivs) = param_override {
                    if let (Some(Some(piv)), Some(top)) = (p_ivs.get(p_idx), tops[li]) {
                        if !escaped.contains(&LocalId(li as u32)) {
                            let clamped = piv.clamp(top);
                            entry_vars[li] = Some(clamped);
                            // Add parameter bounds (and shifted variants for fixed-point Q16) to
                            // widening thresholds so Newton-Raphson loops converge at `n.hi`.
                            thresholds.push(clamped.lo);
                            thresholds.push(clamped.hi);
                            if clamped.hi > 0 {
                                if let Some(sh) = clamped.hi.checked_shl(16) {
                                    thresholds.push(sh);
                                }
                            }
                        }
                    }
                }
                if let Some(elem_top) = vec_elem_int_bounds(&local.ty) {
                    let v_iv = vec_param_in
                        .and_then(|vp| vp.get(p_idx).copied().flatten())
                        .map(|iv| iv.clamp(elem_top))
                        .unwrap_or(elem_top);
                    vec_elems.insert(LocalId(li as u32), Some(v_iv));
                }
                p_idx += 1;
            }
        }
    }
    thresholds.sort_unstable();
    thresholds.dedup();

    // Run up to 2 passes if vec_elems grows during intra-procedural analysis (so loop_clamps
    // and reads see converged vec_elems).
    let mut block_in: Vec<Option<State>> = vec![None; blocks.len()];
    let mut prev_vec_elems: HashMap<LocalId, Option<Interval>> = HashMap::new();
    for _vec_pass in 0..3 {
        let loop_clamps = compute_loop_clamps(
            func,
            blocks,
            &block_index,
            &backedges,
            &entry_vars,
            &vec_aliases,
            &vec_elems,
            &tops,
            &escaped,
        );

        block_in = vec![None; blocks.len()];
        let mut visits: Vec<u32> = vec![0; blocks.len()];
        let mut worklist: VecDeque<usize> = VecDeque::new();

        block_in[0] = Some(State {
            vars: entry_vars.clone(),
            bools: HashMap::new(),
            le_pairs: Vec::new(),
            nonzero: Vec::new(),
            not_both_zero: Vec::new(),
            shift_src: HashMap::new(),
            div_src: HashMap::new(),
            zero_equiv: HashMap::new(),
            copy_of: HashMap::new(),
        });
        worklist.push_back(0);

        // Fixed-point iteration: only widen on true DFS backedges after 16 visits.
        const WIDEN_AFTER: u32 = 16;
        let max_steps = blocks.len().saturating_mul(256).max(2048);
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
                    safe_vec_stmts: HashSet::new(),
                    safe_vec_calls: HashSet::new(),
                    ret_iv: ret_top,
                    calls: Vec::new(),
                    vec_param_out: func
                        .locals
                        .iter()
                        .filter(|l| l.is_param)
                        .map(|l| vec_elem_int_bounds(&l.ty))
                        .collect(),
                };
            }
            let Some(mut state) = block_in[bi].clone() else {
                continue;
            };
            let block = &blocks[bi];
            for stmt in &block.stmts {
                step_stmt(
                    &stmt.kind,
                    &mut state,
                    func,
                    &tops,
                    &escaped,
                    &vec_aliases,
                    &mut vec_elems,
                    None,
                );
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
                        if existing.join_with(&edge_state, widen, &tops, &thresholds, &loop_clamps)
                        {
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
                    args,
                    dest,
                    target: Some(target),
                    ..
                }) => {
                    let cname = callee_fn_name(callee);
                    // Handle Vec runtime operations for sound element range tracking.
                    if let Some(name) = cname {
                        if name.starts_with("build_hvec_new_") {
                            if let Some(d) = dest {
                                vec_elems.entry(*d).or_insert(None);
                            }
                        } else if name.starts_with("build_hvec_push_") && args.len() == 2 {
                            if let MirValue::Local(vid) = &args[0] {
                                let root = resolve_vec_root(*vid, &vec_aliases);
                                if let Some(elem_top) = func
                                    .locals
                                    .get(root.0 as usize)
                                    .and_then(|l| vec_elem_int_bounds(&l.ty))
                                {
                                    let val_iv = eval_value(&args[1], &state, &tops)
                                        .unwrap_or(elem_top)
                                        .clamp(elem_top);
                                    let slot = vec_elems.entry(root).or_insert(None);
                                    *slot = Some(match *slot {
                                        None => val_iv,
                                        Some(cur) => cur.join(val_iv),
                                    });
                                }
                            }
                        } else if name.starts_with("build_hvec_set_") && args.len() == 3 {
                            if let MirValue::Local(vid) = &args[0] {
                                let root = resolve_vec_root(*vid, &vec_aliases);
                                if let Some(elem_top) = func
                                    .locals
                                    .get(root.0 as usize)
                                    .and_then(|l| vec_elem_int_bounds(&l.ty))
                                {
                                    let val_iv = eval_value(&args[2], &state, &tops)
                                        .unwrap_or(elem_top)
                                        .clamp(elem_top);
                                    let slot = vec_elems.entry(root).or_insert(None);
                                    *slot = Some(match *slot {
                                        None => val_iv,
                                        Some(cur) => cur.join(val_iv),
                                    });
                                }
                            }
                        } else if name.starts_with("build_hvec_get_") || name == "build_hvec_len" {
                            // Read-only Vec op; handled below for dest.
                        } else if closed_fns.contains(name) {
                            // Propagate any mutated Vec element bounds from callee summary.
                            if let Some(v_outs) = vec_param_out_summaries.get(name) {
                                for (ai, arg) in args.iter().enumerate() {
                                    if let (MirValue::Local(vid), Some(Some(out_iv))) =
                                        (arg, v_outs.get(ai))
                                    {
                                        let root = resolve_vec_root(*vid, &vec_aliases);
                                        if let Some(elem_top) = func
                                            .locals
                                            .get(root.0 as usize)
                                            .and_then(|l| vec_elem_int_bounds(&l.ty))
                                        {
                                            let slot = vec_elems.entry(root).or_insert(None);
                                            *slot = Some(match *slot {
                                                None => out_iv.clamp(elem_top),
                                                Some(cur) => cur.join(out_iv.clamp(elem_top)),
                                            });
                                        }
                                    }
                                }
                            }
                        } else {
                            // External / unknown call: any Vec argument may be mutated arbitrarily -> TOP.
                            for arg in args {
                                if let MirValue::Local(vid) = arg {
                                    let root = resolve_vec_root(*vid, &vec_aliases);
                                    if let Some(elem_top) = func
                                        .locals
                                        .get(root.0 as usize)
                                        .and_then(|l| vec_elem_int_bounds(&l.ty))
                                    {
                                        vec_elems.insert(root, Some(elem_top));
                                    }
                                }
                            }
                        }
                    }

                    // Avoid poisoning downstream closed callees with TOP before a closed callee
                    // has been analyzed in an earlier inter-procedural round.
                    if !allow_unanalyzed_top {
                        if let Some(name) = cname {
                            if closed_fns.contains(name)
                                && !leaf_fns.contains_key(name)
                                && !ret_summaries.contains_key(name)
                            {
                                continue;
                            }
                        }
                    }

                    if let Some(d) = dest {
                        let idx = d.0 as usize;
                        if let Some(top) = tops.get(idx).copied().flatten() {
                            let hvec_get_iv = cname.and_then(|n| {
                                if n.starts_with("build_hvec_get_") {
                                    if let Some(MirValue::Local(vid)) = args.first() {
                                        let root = resolve_vec_root(*vid, &vec_aliases);
                                        return vec_elems.get(&root).copied().flatten();
                                    }
                                }
                                None
                            });
                            // Context-sensitive evaluation for small acyclic pure leaf helpers
                            // (e.g. `iabs`, `imax`, `imin`) so disjoint call sites do not widen each other.
                            let leaf_iv = if hvec_get_iv.is_none() {
                                cname.and_then(|n| leaf_fns.get(n)).and_then(|&lf| {
                                    let arg_ivs: Vec<Option<Interval>> =
                                        args.iter().map(|a| eval_value(a, &state, &tops)).collect();
                                    let empty_r = HashMap::new();
                                    let empty_v = HashMap::new();
                                    let empty_c = HashSet::new();
                                    let empty_l = HashMap::new();
                                    analyze_function_with(
                                        lf,
                                        Some(&arg_ivs),
                                        None,
                                        None,
                                        &empty_r,
                                        &empty_v,
                                        &empty_c,
                                        &empty_l,
                                        true,
                                        false,
                                    )
                                    .ret_iv
                                })
                            } else {
                                None
                            };
                            let summary_iv = hvec_get_iv.or(leaf_iv).or_else(|| {
                                cname.and_then(|n| ret_summaries.get(n)).copied().flatten()
                            });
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
                                BoolFact::Refine {
                                    ivs,
                                    le_pairs,
                                    nonzero,
                                    not_both_zero,
                                } => {
                                    ivs.iter().any(|(id, _)| id == d)
                                        || le_pairs.iter().any(|(a, b)| a == d || b == d)
                                        || nonzero.iter().any(|id| id == d)
                                        || not_both_zero.iter().any(|(a, b)| a == d || b == d)
                                }
                            };
                            !mentions(t) && !mentions(f)
                        });
                        state.clear_local_rels(*d);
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

        if vec_elems == prev_vec_elems {
            break;
        }
        prev_vec_elems = vec_elems.clone();
    }

    // Final pass over the converged fixed point to collect safe ops, safe vec bounds, return range, and call args.
    let ret_top = match func.sig.ret {
        MirType::Int(sz, signed) => int_type_bounds(sz, signed),
        _ => None,
    };
    let mut dummy_vec_elems = vec_elems.clone();
    for (bi, block) in blocks.iter().enumerate() {
        let Some(mut state) = block_in[bi].clone() else {
            continue;
        };
        let blk_vec_lens = &vec_min_lens[bi];
        for (si, stmt) in block.stmts.iter().enumerate() {
            if collect_safe {
                // Check if Vec IndexAccess / IndexStore is proven in-bounds (`0 <= idx < min_len`).
                let vec_access: Option<(&MirValue, &MirValue)> = match &stmt.kind {
                    MirStmtKind::Assign {
                        value: MirRValue::IndexAccess { base, index, .. },
                        ..
                    } => Some((base, index)),
                    MirStmtKind::IndexStore { base, index, .. } => Some((base, index)),
                    _ => None,
                };
                if let Some((MirValue::Local(vid), idx_val)) = vec_access {
                    let root = resolve_vec_root(*vid, &vec_aliases);
                    if let (Some(&min_l), Some(idx_iv)) =
                        (blk_vec_lens.get(&root), eval_value(idx_val, &state, &tops))
                    {
                        if idx_iv.lo >= 0 && idx_iv.hi < (min_l as i128) {
                            safe_vec_stmts.insert((block.id.0, si));
                        }
                    }
                }
                let mut safe = None;
                step_stmt(
                    &stmt.kind,
                    &mut state,
                    func,
                    &tops,
                    &escaped,
                    &vec_aliases,
                    &mut dummy_vec_elems,
                    Some(&mut safe),
                );
                if let Some(op) = safe {
                    safe_ops.insert((block.id.0, si), op);
                }
            } else {
                step_stmt(
                    &stmt.kind,
                    &mut state,
                    func,
                    &tops,
                    &escaped,
                    &vec_aliases,
                    &mut dummy_vec_elems,
                    None,
                );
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
                    if collect_safe
                        && (name.starts_with("build_hvec_get_")
                            || name.starts_with("build_hvec_set_"))
                        && args.len() >= 2
                    {
                        if let MirValue::Local(vid) = &args[0] {
                            let root = resolve_vec_root(*vid, &vec_aliases);
                            if let (Some(&min_l), Some(idx_iv)) =
                                (blk_vec_lens.get(&root), eval_value(&args[1], &state, &tops))
                            {
                                if idx_iv.lo >= 0 && idx_iv.hi < (min_l as i128) {
                                    safe_vec_calls.insert(block.id.0);
                                }
                            }
                        }
                    }
                    let arg_ivs: Vec<Option<Interval>> =
                        args.iter().map(|a| eval_value(a, &state, &tops)).collect();
                    let arg_vec_ivs: Vec<Option<Interval>> = args
                        .iter()
                        .map(|a| {
                            if let MirValue::Local(vid) = a {
                                let root = resolve_vec_root(*vid, &vec_aliases);
                                vec_elems.get(&root).copied().flatten()
                            } else {
                                None
                            }
                        })
                        .collect();
                    let arg_vec_lens: Vec<Option<usize>> = args
                        .iter()
                        .map(|a| {
                            if let MirValue::Local(vid) = a {
                                let root = resolve_vec_root(*vid, &vec_aliases);
                                blk_vec_lens.get(&root).copied()
                            } else {
                                None
                            }
                        })
                        .collect();
                    calls.push((name.to_string(), arg_ivs, arg_vec_ivs, arg_vec_lens));
                }
            }
            _ => {}
        }
    }

    let vec_param_out: Vec<Option<Interval>> = func
        .locals
        .iter()
        .enumerate()
        .filter(|(_, l)| l.is_param)
        .map(|(li, l)| {
            if vec_elem_int_bounds(&l.ty).is_some() {
                vec_elems.get(&LocalId(li as u32)).copied().flatten()
            } else {
                None
            }
        })
        .collect();

    FnSummary {
        safe_ops,
        safe_vec_stmts,
        safe_vec_calls,
        ret_iv,
        calls,
        vec_param_out,
    }
}

/// Collect function names whose address is used outside a direct Call callee position.
fn collect_addr_taken_fns(module: &MirModule) -> HashSet<String> {
    fn scan_val(v: &MirValue, taken: &mut HashSet<String>) {
        if let MirValue::Function(name) | MirValue::Global(name) = v {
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

/// Sound module-wide interval analysis with inter-procedural parameter, return, Vec-element,
/// and Vec-length summaries for module-closed internal functions.
pub(super) fn analyze_module(module: &MirModule) -> ModuleRangeInfo {
    let addr_taken = collect_addr_taken_fns(module);
    let closed_fns: HashSet<String> = module
        .functions
        .iter()
        .filter(|f| {
            f.blocks.is_some()
                && f.linkage == Linkage::Internal
                && !f.is_c_export
                && f.shader_stage.is_none()
                && f.name.as_ref() != "main"
                && !addr_taken.contains(f.name.as_ref())
        })
        .map(|f| f.name.to_string())
        .collect();

    // Identify small acyclic pure leaf functions (<= 6 blocks, no calls, no backedges,
    // returning an integer) for context-sensitive call-site evaluation (`iabs`, `imax`, `imin`, etc.).
    let mut leaf_fns: HashMap<String, &MirFunction> = HashMap::new();
    for f in &module.functions {
        if !closed_fns.contains(f.name.as_ref()) || !matches!(f.sig.ret, MirType::Int(..)) {
            continue;
        }
        let Some(blocks) = &f.blocks else {
            continue;
        };
        if blocks.is_empty() || blocks.len() > 6 {
            continue;
        }
        let has_calls = blocks
            .iter()
            .any(|b| matches!(b.terminator, Some(MirTerminator::Call { .. })));
        if has_calls {
            continue;
        }
        let bidx: HashMap<u32, usize> = blocks
            .iter()
            .enumerate()
            .map(|(i, b)| (b.id.0, i))
            .collect();
        if compute_backedges(blocks, &bidx).is_empty() {
            leaf_fns.insert(f.name.to_string(), f);
        }
    }

    // param_in[fn_name] = vec of joined arg intervals once at least one call is observed.
    let mut param_in: HashMap<String, Vec<Option<Interval>>> = HashMap::new();
    let mut vec_param_in: HashMap<String, Vec<Option<Interval>>> = HashMap::new();
    let mut vec_len_in: HashMap<String, Vec<Option<usize>>> = HashMap::new();
    let mut vec_param_out: HashMap<String, Vec<Option<Interval>>> = HashMap::new();
    let mut ret_out: HashMap<String, Option<Interval>> = HashMap::new();

    // Non-closed functions start with TOP parameters and unknown (None) Vec lengths.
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
            let vp_tops: Vec<Option<Interval>> = f
                .locals
                .iter()
                .filter(|l| l.is_param)
                .map(|l| vec_elem_int_bounds(&l.ty))
                .collect();
            let vl_none: Vec<Option<usize>> = f
                .locals
                .iter()
                .filter(|l| l.is_param)
                .map(|_| None)
                .collect();
            param_in.insert(f.name.to_string(), p_tops);
            vec_param_in.insert(f.name.to_string(), vp_tops);
            vec_len_in.insert(f.name.to_string(), vl_none);
        }
        if f.blocks.is_none() && !closed_fns.contains(f.name.as_ref()) {
            let r_top = match f.sig.ret {
                MirType::Int(sz, signed) => int_type_bounds(sz, signed),
                _ => None,
            };
            ret_out.insert(f.name.to_string(), r_top);
        }
    }

    let mut converged = false;
    for round in 0..24 {
        let allow_unanalyzed_top = round >= 16;
        let mut next_param_in = param_in.clone();
        let mut next_vec_param_in = vec_param_in.clone();
        let mut next_vec_len_in = vec_len_in.clone();
        let mut next_vec_param_out = vec_param_out.clone();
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
            let vp_ivs = vec_param_in.get(name).map(|v| v.as_slice());
            let vl_in = vec_len_in.get(name).map(|v| v.as_slice());
            let summary = analyze_function_with(
                f,
                Some(p_ivs),
                vp_ivs,
                vl_in,
                &ret_out,
                &vec_param_out,
                &closed_fns,
                &leaf_fns,
                allow_unanalyzed_top,
                false,
            );
            // Record return summary (including `None` for void/non-int functions so callers know
            // the callee has been analyzed).
            match summary.ret_iv {
                Some(riv) => {
                    let entry = next_ret_out.entry(name.to_string()).or_insert(None);
                    *entry = Some(match *entry {
                        None => riv,
                        Some(cur) => cur.join(riv),
                    });
                }
                None => {
                    if !matches!(f.sig.ret, MirType::Int(..)) {
                        next_ret_out.entry(name.to_string()).or_insert(None);
                    }
                }
            }
            // Merge vec_param_out.
            match next_vec_param_out.get_mut(name) {
                None => {
                    next_vec_param_out.insert(name.to_string(), summary.vec_param_out);
                }
                Some(existing) => {
                    for (slot, oiv) in existing.iter_mut().zip(summary.vec_param_out.into_iter()) {
                        *slot = match (*slot, oiv) {
                            (Some(a), Some(b)) => Some(a.join(b)),
                            (None, Some(b)) => Some(b),
                            (a, None) => a,
                        };
                    }
                }
            }
            for (callee, arg_ivs, arg_vec_ivs, arg_vec_lens) in summary.calls {
                if !closed_fns.contains(&callee) {
                    continue;
                }
                match next_param_in.get_mut(&callee) {
                    None => {
                        next_param_in.insert(callee.clone(), arg_ivs);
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
                match next_vec_param_in.get_mut(&callee) {
                    None => {
                        next_vec_param_in.insert(callee.clone(), arg_vec_ivs);
                    }
                    Some(existing) => {
                        for (slot, aiv) in existing.iter_mut().zip(arg_vec_ivs.into_iter()) {
                            *slot = match (*slot, aiv) {
                                (Some(a), Some(b)) => Some(a.join(b)),
                                (None, Some(b)) => Some(b),
                                (a, None) => a,
                            };
                        }
                    }
                }
                // Sound lower bound for Vec length: take minimum across all call sites;
                // if any call site has unknown length (`None`), result is `None`.
                match next_vec_len_in.get_mut(&callee) {
                    None => {
                        next_vec_len_in.insert(callee, arg_vec_lens);
                    }
                    Some(existing) => {
                        for (slot, alen) in existing.iter_mut().zip(arg_vec_lens.into_iter()) {
                            *slot = match (*slot, alen) {
                                (Some(a), Some(b)) => Some(a.min(b)),
                                _ => None,
                            };
                        }
                    }
                }
            }
        }
        if next_param_in == param_in
            && next_vec_param_in == vec_param_in
            && next_vec_len_in == vec_len_in
            && next_vec_param_out == vec_param_out
            && next_ret_out == ret_out
        {
            converged = true;
            break;
        }
        param_in = next_param_in;
        vec_param_in = next_vec_param_in;
        vec_len_in = next_vec_len_in;
        vec_param_out = next_vec_param_out;
        ret_out = next_ret_out;
    }

    let mut out = ModuleRangeInfo::default();
    let empty_rets = HashMap::new();
    let empty_vouts = HashMap::new();
    for f in &module.functions {
        if f.blocks.is_none() {
            continue;
        }
        let summary = if converged {
            let p_ovr = param_in.get(f.name.as_ref()).map(|v| v.as_slice());
            let vp_ovr = vec_param_in.get(f.name.as_ref()).map(|v| v.as_slice());
            let vl_ovr = vec_len_in.get(f.name.as_ref()).map(|v| v.as_slice());
            analyze_function_with(
                f,
                p_ovr,
                vp_ovr,
                vl_ovr,
                &ret_out,
                &vec_param_out,
                &closed_fns,
                &leaf_fns,
                true,
                true,
            )
        } else {
            analyze_function_with(
                f,
                None,
                None,
                None,
                &empty_rets,
                &empty_vouts,
                &closed_fns,
                &leaf_fns,
                true,
                true,
            )
        };
        let fname = f.name.to_string();
        out.safe_ops.insert(fname.clone(), summary.safe_ops);
        if !summary.safe_vec_stmts.is_empty() {
            out.safe_vec_stmts
                .insert(fname.clone(), summary.safe_vec_stmts);
        }
        if !summary.safe_vec_calls.is_empty() {
            out.safe_vec_calls.insert(fname, summary.safe_vec_calls);
        }
    }
    out
}
