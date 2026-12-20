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
    /// `i64 * i64` proven `0 <= a, b, a*b <= u32::MAX`: exact 32-bit unsigned multiply (AVX2 `vpmuludq`/`vpmulld`).
    NarrowU32Mul,
    /// `i64 * i64` proven `i32::MIN <= a, b, a*b <= i32::MAX`: exact 32-bit signed multiply (AVX2 `vpmulld`).
    NarrowI32Mul,
    /// `/` or `%` proven to have non-zero divisor and (for signed) no `MIN / -1`.
    PlainDivRem,
    /// Signed `i64 / i64` proven `a >= 0, b >= 1`: exact 64-bit unsigned division.
    UnsignedDiv,
    /// Signed `i64 / i64` proven `0 <= a <= u32::MAX, 1 <= b <= u32::MAX`: exact 32-bit unsigned division.
    NarrowU32Div,
    /// Signed `i64 / i64` proven `i32::MIN < a <= i32::MAX, i32::MIN < b <= i32::MAX, b != 0`: exact 32-bit signed division.
    NarrowI32Div,
    /// Signed `a / 2^k` where `a >= 0` is proven: exact unsigned right-shift.
    UnsignedShiftDiv(u32),
    /// Signed `a % c` where `0 <= a < c` is proven: exact identity `a` (zero instructions).
    IdentityLeft,
    /// Signed `i64 % c` where `0 <= a <= u32::MAX` and `1 <= c <= u32::MAX`: exact 32-bit unsigned modulo (AVX2 SIMD).
    NarrowU32ConstRem(u32),
    /// Signed `i64 % c` where `i32::MIN < a <= i32::MAX` and `1 <= c <= i32::MAX`: exact 32-bit signed modulo.
    NarrowI32ConstRem(i32),
    /// Signed `a % c` where `a >= 0` and `c > 0` constant are proven: exact unsigned rem.
    UnsignedConstRem(u128),
}

/// Compact C integer storage width proven lossless for all elements written to a local `Vec<i64>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NarrowIntWidth {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
}

impl NarrowIntWidth {
    pub(super) fn c_type(self) -> &'static str {
        match self {
            Self::U8 => "uint8_t",
            Self::I8 => "int8_t",
            Self::U16 => "uint16_t",
            Self::I16 => "int16_t",
            Self::U32 => "uint32_t",
            Self::I32 => "int32_t",
        }
    }

    pub(super) fn byte_size(self) -> usize {
        match self {
            Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 => 4,
        }
    }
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
    /// `fn_name -> set of (block_id, stmt_idx)` safe to speculate into predecessor `If` blocks.
    pub(super) speculatable_vec_stmts: HashMap<String, HashSet<(u32, usize)>>,
    /// `fn_name -> set of block_id` safe to speculate into predecessor `If` blocks.
    pub(super) speculatable_vec_calls: HashMap<String, HashSet<u32>>,
    /// `fn_name -> root_vec_local -> static max push count` for non-shrinking local `Vec`s.
    pub(super) vec_max_lens: HashMap<String, HashMap<LocalId, usize>>,
    /// `fn_name -> Vec_new dest local -> pre-reserve capacity` for non-loop-allocated heap `Vec`s.
    pub(super) vec_reserve_caps: HashMap<String, HashMap<LocalId, usize>>,
    /// `fn_name -> root_vec_local -> NarrowIntWidth` when all stored elements fit in `< 8` bytes.
    pub(super) vec_narrow_widths: HashMap<String, HashMap<LocalId, NarrowIntWidth>>,
    /// `fn_name -> param_local -> exact constant value` proven across all call sites.
    pub(super) const_params: HashMap<String, HashMap<LocalId, i128>>,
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
    /// Conjunction of `(local_id, interval)` refinements, `a <= b` pairs, `a < b` pairs,
    /// `nonzero` locals, and `not_both_zero` pairs.
    Refine {
        ivs: Vec<(LocalId, Interval)>,
        le_pairs: Vec<(LocalId, LocalId)>,
        lt_pairs: Vec<(LocalId, LocalId)>,
        nonzero: Vec<LocalId>,
        not_both_zero: Vec<(LocalId, LocalId)>,
    },
}

impl BoolFact {
    fn top() -> Self {
        Self::Refine {
            ivs: Vec::new(),
            le_pairs: Vec::new(),
            lt_pairs: Vec::new(),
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
                lt_pairs,
                nonzero,
                not_both_zero,
            } if ivs.is_empty()
                && le_pairs.is_empty()
                && lt_pairs.is_empty()
                && nonzero.is_empty()
                && not_both_zero.is_empty()
        )
    }

    fn join(a: &Self, b: &Self) -> Self {
        match (a, b) {
            (Self::Impossible, other) | (other, Self::Impossible) => other.clone(),
            (
                Self::Refine {
                    ivs: ra,
                    le_pairs: la,
                    lt_pairs: lta,
                    nonzero: na,
                    not_both_zero: nbza,
                },
                Self::Refine {
                    ivs: rb,
                    le_pairs: lb,
                    lt_pairs: ltb,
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
                let mut lt_pairs = Vec::new();
                for p in lta {
                    if ltb.contains(p) {
                        lt_pairs.push(*p);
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
                    lt_pairs,
                    nonzero,
                    not_both_zero,
                }
            }
        }
    }

    fn and(a: &Self, b: &Self) -> Self {
        match (a, b) {
            (Self::Impossible, _) | (_, Self::Impossible) => Self::Impossible,
            (
                Self::Refine {
                    ivs: ra,
                    le_pairs: la,
                    lt_pairs: lta,
                    nonzero: na,
                    not_both_zero: nbza,
                },
                Self::Refine {
                    ivs: rb,
                    le_pairs: lb,
                    lt_pairs: ltb,
                    nonzero: nb,
                    not_both_zero: nbzb,
                },
            ) => {
                let mut ivs = ra.clone();
                for &(id, ivb) in rb {
                    if let Some(slot) = ivs.iter_mut().find(|(aid, _)| *aid == id) {
                        match slot.1.intersect(ivb) {
                            Some(inter) => slot.1 = inter,
                            None => return Self::Impossible,
                        }
                    } else {
                        ivs.push((id, ivb));
                    }
                }
                let mut le_pairs = la.clone();
                for &p in lb {
                    if !le_pairs.contains(&p) {
                        le_pairs.push(p);
                    }
                }
                let mut lt_pairs = lta.clone();
                for &p in ltb {
                    if !lt_pairs.contains(&p) {
                        lt_pairs.push(p);
                    }
                }
                let mut nonzero = na.clone();
                for &id in nb {
                    if !nonzero.contains(&id) {
                        nonzero.push(id);
                    }
                }
                let mut not_both_zero = nbza.clone();
                for &p in nbzb {
                    if !not_both_zero.contains(&p) {
                        not_both_zero.push(p);
                    }
                }
                Self::Refine {
                    ivs,
                    le_pairs,
                    lt_pairs,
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
    /// Strict relational `a < b` pairs known to hold at this program point.
    lt_pairs: Vec<(LocalId, LocalId)>,
    /// Locals known to be `!= 0` (even when their interval spans 0).
    nonzero: Vec<LocalId>,
    /// Canonical pairs `(a, b)` known to satisfy `!(a == 0 && b == 0)`.
    not_both_zero: Vec<(LocalId, LocalId)>,
    /// Locals defined as `src << k` (with `src >= 0`), for exact `(src << k) / rhs` bounds.
    shift_src: HashMap<LocalId, (LocalId, u32)>,
    /// Locals defined as `num / den`, for the AM-GM lemma `den + (num / den) >= 2` when `num >= 1, den >= 1`.
    div_src: HashMap<LocalId, (LocalId, LocalId)>,
    /// Locals defined as `base + c` (`c` signed constant), for refining `base` from `(base + c) <= lim`.
    add_const_src: HashMap<LocalId, (LocalId, i128)>,
    /// Locals defined as `src >> 1` or `src / 2` (with `src >= 0`), for butterfly bounds.
    half_of: HashMap<LocalId, LocalId>,
    /// Locals defined as `src << 1`, `src * 2`, or `src + src`, for butterfly stride bounds.
    double_of: HashMap<LocalId, LocalId>,
    /// Locals defined as `N / src` (`N > 0` constant), for `k * (N / len) < N / 2` reciprocal bounds.
    const_div_by: HashMap<LocalId, (i128, LocalId)>,
    /// Locals defined as `a + b` (two locals), for `(tile_iv + k) + half < N` butterfly bounds.
    sum_src: HashMap<LocalId, (LocalId, LocalId)>,
    /// Locals known to have the same zero-ness as `src` (e.g. `ax = abs(x)`).
    zero_equiv: HashMap<LocalId, LocalId>,
    /// Exact copy alias: `dest = src` (value-identical).
    copy_of: HashMap<LocalId, LocalId>,
    /// Relational `local <= len(vec_root)` pairs for non-shrinking vectors.
    le_vec_len: Vec<(LocalId, LocalId)>,
    /// Strict relational `local < len(vec_root)` pairs for non-shrinking vectors.
    lt_vec_len: Vec<(LocalId, LocalId)>,
    /// Locals defined as `hi - lo` (two locals), for binary-search midpoint `lo + (hi - lo) / 2 < hi`.
    diff_src: HashMap<LocalId, (LocalId, LocalId)>,
}

impl State {
    fn is_nonzero(&self, id: LocalId) -> bool {
        if self.nonzero.contains(&id) {
            return true;
        }
        matches!(self.vars.get(id.0 as usize), Some(Some(iv)) if iv.lo > 0 || iv.hi < 0)
    }

    fn resolve_copy(&self, mut id: LocalId) -> LocalId {
        let mut hops = 0;
        while let Some(&src) = self.copy_of.get(&id) {
            if src == id || hops > 8 {
                break;
            }
            id = src;
            hops += 1;
        }
        id
    }

    fn resolve_zero_root(&self, mut id: LocalId) -> LocalId {
        let mut hops = 0;
        loop {
            if hops > 8 {
                break;
            }
            if let Some(&z) = self.zero_equiv.get(&id) {
                if z != id {
                    id = z;
                    hops += 1;
                    continue;
                }
            }
            if let Some(&c) = self.copy_of.get(&id) {
                if c != id {
                    id = c;
                    hops += 1;
                    continue;
                }
            }
            break;
        }
        id
    }

    fn has_lt(&self, a: LocalId, b: LocalId) -> bool {
        let ar = self.resolve_copy(a);
        let br = self.resolve_copy(b);
        self.lt_pairs.iter().any(|&(x, y)| {
            (x == a || self.resolve_copy(x) == ar) && (y == b || self.resolve_copy(y) == br)
        })
    }

    fn has_le(&self, a: LocalId, b: LocalId) -> bool {
        let ar = self.resolve_copy(a);
        let br = self.resolve_copy(b);
        self.le_pairs.iter().any(|&(x, y)| {
            (x == a || self.resolve_copy(x) == ar) && (y == b || self.resolve_copy(y) == br)
        })
    }

    fn has_le_vec_len(&self, a: LocalId, v: LocalId) -> bool {
        let ar = self.resolve_copy(a);
        self.le_vec_len
            .iter()
            .any(|&(x, vr)| vr == v && (x == a || self.resolve_copy(x) == ar))
    }

    fn has_lt_vec_len(&self, a: LocalId, v: LocalId) -> bool {
        let ar = self.resolve_copy(a);
        self.lt_vec_len
            .iter()
            .any(|&(x, vr)| vr == v && (x == a || self.resolve_copy(x) == ar))
    }

    fn clear_local_rels(&mut self, id: LocalId) {
        self.le_pairs.retain(|&(a, b)| a != id && b != id);
        self.lt_pairs.retain(|&(a, b)| a != id && b != id);
        self.nonzero.retain(|&x| x != id);
        self.not_both_zero.retain(|&(a, b)| a != id && b != id);
        self.shift_src.retain(|&k, (src, _)| k != id && *src != id);
        self.div_src
            .retain(|&k, (n, d)| k != id && *n != id && *d != id);
        self.add_const_src
            .retain(|&k, (base, _)| k != id && *base != id);
        self.half_of.retain(|&k, src| k != id && *src != id);
        self.double_of.retain(|&k, src| k != id && *src != id);
        self.const_div_by
            .retain(|&k, (_, src)| k != id && *src != id);
        self.sum_src
            .retain(|&k, (a, b)| k != id && *a != id && *b != id);
        self.zero_equiv.retain(|&k, src| k != id && *src != id);
        self.copy_of.retain(|&k, src| k != id && *src != id);
        self.le_vec_len.retain(|&(x, _)| x != id);
        self.lt_vec_len.retain(|&(x, _)| x != id);
        self.diff_src
            .retain(|&k, (a, b)| k != id && *a != id && *b != id);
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
        // Join lt_pairs by intersection.
        let mut next_lt: Vec<(LocalId, LocalId)> = self
            .lt_pairs
            .iter()
            .copied()
            .filter(|p| other.lt_pairs.contains(p))
            .collect();
        next_lt.sort_by_key(|&(a, b)| (a.0, b.0));
        next_lt.dedup();
        if next_lt != self.lt_pairs {
            self.lt_pairs = next_lt;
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
        // Join add_const_src by equality.
        let mut next_ac = HashMap::new();
        for (&k, &v) in &self.add_const_src {
            if other.add_const_src.get(&k) == Some(&v) {
                next_ac.insert(k, v);
            }
        }
        if next_ac != self.add_const_src {
            self.add_const_src = next_ac;
            changed = true;
        }
        // Join half_of by equality.
        let mut next_half = HashMap::new();
        for (&k, &v) in &self.half_of {
            if other.half_of.get(&k) == Some(&v) {
                next_half.insert(k, v);
            }
        }
        if next_half != self.half_of {
            self.half_of = next_half;
            changed = true;
        }
        // Join double_of by equality.
        let mut next_dbl = HashMap::new();
        for (&k, &v) in &self.double_of {
            if other.double_of.get(&k) == Some(&v) {
                next_dbl.insert(k, v);
            }
        }
        if next_dbl != self.double_of {
            self.double_of = next_dbl;
            changed = true;
        }
        // Join const_div_by by equality.
        let mut next_cdb = HashMap::new();
        for (&k, &v) in &self.const_div_by {
            if other.const_div_by.get(&k) == Some(&v) {
                next_cdb.insert(k, v);
            }
        }
        if next_cdb != self.const_div_by {
            self.const_div_by = next_cdb;
            changed = true;
        }
        // Join sum_src by equality.
        let mut next_sum = HashMap::new();
        for (&k, &v) in &self.sum_src {
            if other.sum_src.get(&k) == Some(&v) {
                next_sum.insert(k, v);
            }
        }
        if next_sum != self.sum_src {
            self.sum_src = next_sum;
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
        // Join le_vec_len by intersection (`has_le_vec_len` preserves copy equivalence).
        let mut next_le_vl: Vec<(LocalId, LocalId)> = self_prev
            .le_vec_len
            .iter()
            .copied()
            .filter(|&(x, v)| other.has_le_vec_len(x, v))
            .collect();
        next_le_vl.sort_by_key(|&(x, v)| (x.0, v.0));
        next_le_vl.dedup();
        if next_le_vl != self.le_vec_len {
            self.le_vec_len = next_le_vl;
            changed = true;
        }
        // Join lt_vec_len by intersection.
        let mut next_lt_vl: Vec<(LocalId, LocalId)> = self_prev
            .lt_vec_len
            .iter()
            .copied()
            .filter(|&(x, v)| other.has_lt_vec_len(x, v))
            .collect();
        next_lt_vl.sort_by_key(|&(x, v)| (x.0, v.0));
        next_lt_vl.dedup();
        if next_lt_vl != self.lt_vec_len {
            self.lt_vec_len = next_lt_vl;
            changed = true;
        }
        // Join diff_src by equality.
        let mut next_diff = HashMap::new();
        for (&k, &v) in &self.diff_src {
            if other.diff_src.get(&k) == Some(&v) {
                next_diff.insert(k, v);
            }
        }
        if next_diff != self.diff_src {
            self.diff_src = next_diff;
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
                lt_pairs,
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
                    let mut refined_iv: Option<Interval> = None;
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
                                refined_iv = Some(narrowed);
                            }
                            None => return false,
                        }
                    }
                    // Affine back-refinement: if `id == base + c` is narrowed to `[lo, hi]`,
                    // then `base` is mathematically in `[lo - c, hi - c]`.
                    if let (Some(niv), Some(&(base, c))) = (refined_iv, self.add_const_src.get(id))
                    {
                        if !escaped.contains(&base) {
                            let base_lo = niv.lo.checked_sub(c).unwrap_or(i128::MIN);
                            let base_hi = niv.hi.checked_sub(c).unwrap_or(i128::MAX);
                            if let Some(Some(bcur)) = self.vars.get_mut(base.0 as usize) {
                                match bcur.intersect(Interval {
                                    lo: base_lo,
                                    hi: base_hi,
                                }) {
                                    Some(bn) => *bcur = bn,
                                    None => return false,
                                }
                            }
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
                for &(a, b) in lt_pairs {
                    if !escaped.contains(&a) && !escaped.contains(&b) {
                        if !self.lt_pairs.contains(&(a, b)) {
                            self.lt_pairs.push((a, b));
                        }
                        if !self.le_pairs.contains(&(a, b)) {
                            self.le_pairs.push((a, b));
                        }
                        // Relational interval narrowing: `a < b` => `a.hi <= b.hi - 1` and `b.lo >= a.lo + 1`.
                        if let (Some(Some(a_iv)), Some(Some(b_iv))) = (
                            self.vars.get(a.0 as usize).copied(),
                            self.vars.get(b.0 as usize).copied(),
                        ) {
                            if let Some(max_a) = b_iv.hi.checked_sub(1) {
                                match a_iv.intersect(Interval {
                                    lo: i128::MIN,
                                    hi: max_a,
                                }) {
                                    Some(na) => self.vars[a.0 as usize] = Some(na),
                                    None => return false,
                                }
                            }
                            if let Some(min_b) = a_iv.lo.checked_add(1) {
                                match b_iv.intersect(Interval {
                                    lo: min_b,
                                    hi: i128::MAX,
                                }) {
                                    Some(nb) => self.vars[b.0 as usize] = Some(nb),
                                    None => return false,
                                }
                            }
                        }
                        // Transitive Vec-length bound: `a < b` and `b <= len(v)` => `a < len(v)`.
                        let b_vecs: Vec<LocalId> = self
                            .le_vec_len
                            .iter()
                            .filter(|&&(x, _)| {
                                x == b || self.resolve_copy(x) == self.resolve_copy(b)
                            })
                            .map(|&(_, v)| v)
                            .chain(
                                self.lt_vec_len
                                    .iter()
                                    .filter(|&&(x, _)| {
                                        x == b || self.resolve_copy(x) == self.resolve_copy(b)
                                    })
                                    .map(|&(_, v)| v),
                            )
                            .collect();
                        for v in b_vecs {
                            if !self.lt_vec_len.contains(&(a, v)) {
                                self.lt_vec_len.push((a, v));
                            }
                            if !self.le_vec_len.contains(&(a, v)) {
                                self.le_vec_len.push((a, v));
                            }
                        }
                    }
                }
                for &(a, b) in le_pairs {
                    if !escaped.contains(&a) && !escaped.contains(&b) {
                        if !self.le_pairs.contains(&(a, b)) {
                            self.le_pairs.push((a, b));
                        }
                        // Relational interval narrowing: `a <= b` => `a.hi <= b.hi` and `b.lo >= a.lo`.
                        if let (Some(Some(a_iv)), Some(Some(b_iv))) = (
                            self.vars.get(a.0 as usize).copied(),
                            self.vars.get(b.0 as usize).copied(),
                        ) {
                            match a_iv.intersect(Interval {
                                lo: i128::MIN,
                                hi: b_iv.hi,
                            }) {
                                Some(na) => self.vars[a.0 as usize] = Some(na),
                                None => return false,
                            }
                            match b_iv.intersect(Interval {
                                lo: a_iv.lo,
                                hi: i128::MAX,
                            }) {
                                Some(nb) => self.vars[b.0 as usize] = Some(nb),
                                None => return false,
                            }
                        }
                        let b_le_vecs: Vec<LocalId> = self
                            .le_vec_len
                            .iter()
                            .filter(|&&(x, _)| {
                                x == b || self.resolve_copy(x) == self.resolve_copy(b)
                            })
                            .map(|&(_, v)| v)
                            .collect();
                        for v in b_le_vecs {
                            if !self.le_vec_len.contains(&(a, v)) {
                                self.le_vec_len.push((a, v));
                            }
                        }
                        let b_lt_vecs: Vec<LocalId> = self
                            .lt_vec_len
                            .iter()
                            .filter(|&&(x, _)| {
                                x == b || self.resolve_copy(x) == self.resolve_copy(b)
                            })
                            .map(|&(_, v)| v)
                            .collect();
                        for v in b_lt_vecs {
                            if !self.lt_vec_len.contains(&(a, v)) {
                                self.lt_vec_len.push((a, v));
                            }
                        }
                        // If a >= 0, a <= b, and !(a == 0 && b == 0), then b >= 1!
                        let a_ge_0 =
                            matches!(self.vars.get(a.0 as usize), Some(Some(iv)) if iv.lo >= 0);
                        if a_ge_0 {
                            let a_root = self.resolve_zero_root(a);
                            let b_root = self.resolve_zero_root(b);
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
                    let safe = if signed && matches!(size, IntSize::I64 | IntSize::ISize) {
                        let u32_hi = u32::MAX as i128;
                        let i32_lo = i32::MIN as i128;
                        let i32_hi = i32::MAX as i128;
                        if l.lo >= 0
                            && r.lo >= 0
                            && l.hi <= u32_hi
                            && r.hi <= u32_hi
                            && res.hi <= u32_hi
                        {
                            SafeOp::NarrowU32Mul
                        } else if l.lo >= i32_lo
                            && l.hi <= i32_hi
                            && r.lo >= i32_lo
                            && r.hi <= i32_hi
                            && res.lo >= i32_lo
                            && res.hi <= i32_hi
                        {
                            SafeOp::NarrowI32Mul
                        } else {
                            SafeOp::PlainArith
                        }
                    } else {
                        SafeOp::PlainArith
                    };
                    return (res, Some(safe));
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
                } else if signed && matches!(size, IntSize::I64 | IntSize::ISize) {
                    let u32_hi = u32::MAX as i128;
                    let i32_lo = i32::MIN as i128;
                    let i32_hi = i32::MAX as i128;
                    if l.lo >= 0 && l.hi <= u32_hi && r.lo >= 1 && r.hi <= u32_hi {
                        Some(SafeOp::NarrowU32Div)
                    } else if l.lo > i32_lo && l.hi <= i32_hi && r.lo > i32_lo && r.hi <= i32_hi {
                        Some(SafeOp::NarrowI32Div)
                    } else if l.lo >= 0 && r.lo >= 1 {
                        Some(SafeOp::UnsignedDiv)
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
            } else if r.hi < 0
                && !(l.lo == i128::MIN && r.hi == -1)
                && !(l.hi == i128::MIN && r.lo == -1)
            {
                let c1 = l.lo / r.lo;
                let c2 = l.lo / r.hi;
                let c3 = l.hi / r.lo;
                let c4 = l.hi / r.hi;
                Interval {
                    lo: c1.min(c2).min(c3).min(c4),
                    hi: c1.max(c2).max(c3).max(c4),
                }
                .clamp(bounds)
            } else {
                bounds
            };
            (res, safe)
        }
        BinOp::Rem => {
            let div_nonzero = r.lo > 0 || r.hi < 0;
            let no_min_neg1 = !signed || !(l.lo <= bounds.lo && r.lo <= -1 && r.hi >= -1);
            let safe = if div_nonzero && no_min_neg1 {
                if signed && l.lo >= 0 && r.lo > 0 && l.hi < r.lo {
                    Some(SafeOp::IdentityLeft)
                } else if signed && l.lo >= 0 && r.lo == r.hi && r.lo > 0 {
                    if matches!(size, IntSize::I64 | IntSize::ISize)
                        && l.hi <= (u32::MAX as i128)
                        && r.lo <= (u32::MAX as i128)
                    {
                        Some(SafeOp::NarrowU32ConstRem(r.lo as u32))
                    } else {
                        Some(SafeOp::UnsignedConstRem(r.lo as u128))
                    }
                } else if signed
                    && matches!(size, IntSize::I64 | IntSize::ISize)
                    && l.lo > (i32::MIN as i128)
                    && l.hi <= (i32::MAX as i128)
                    && r.lo == r.hi
                    && r.lo >= 1
                    && r.lo <= (i32::MAX as i128)
                {
                    Some(SafeOp::NarrowI32ConstRem(r.lo as i32))
                } else if signed && matches!(size, IntSize::I64 | IntSize::ISize) {
                    let u32_hi = u32::MAX as i128;
                    let i32_lo = i32::MIN as i128;
                    let i32_hi = i32::MAX as i128;
                    if l.lo >= 0 && l.hi <= u32_hi && r.lo >= 1 && r.hi <= u32_hi {
                        Some(SafeOp::NarrowU32Div)
                    } else if l.lo > i32_lo && l.hi <= i32_hi && r.lo > i32_lo && r.hi <= i32_hi {
                        Some(SafeOp::NarrowI32Div)
                    } else if l.lo >= 0 && r.lo >= 1 {
                        Some(SafeOp::UnsignedDiv)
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
            if r.lo >= 0 && r.hi < bits {
                let sh_lo = r.lo as u32;
                let sh_hi = r.hi as u32;
                let c1 = l.lo >> sh_lo;
                let c2 = l.lo >> sh_hi;
                let c3 = l.hi >> sh_lo;
                let c4 = l.hi >> sh_hi;
                return (
                    Interval {
                        lo: c1.min(c2).min(c3).min(c4),
                        hi: c1.max(c2).max(c3).max(c4),
                    }
                    .clamp(bounds),
                    None,
                );
            }
            (bounds, None)
        }
        BinOp::Shl => {
            let bits = int_bit_width(size) as i128;
            if l.lo >= 0 && r.lo >= 0 && r.hi < bits {
                let sh_lo = r.lo as u32;
                let sh_hi = r.hi as u32;
                if let (Some(lo), Some(hi)) = (l.lo.checked_shl(sh_lo), l.hi.checked_shl(sh_hi)) {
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
    let mut t_lt = Vec::new();
    let mut f_lt = Vec::new();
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
                BinOp::Lt => {
                    t_lt.push((*lid, *rid));
                    t_le.push((*lid, *rid));
                    f_le.push((*rid, *lid));
                }
                BinOp::Le => {
                    t_le.push((*lid, *rid));
                    f_lt.push((*rid, *lid));
                    f_le.push((*rid, *lid));
                }
                BinOp::Gt => {
                    t_lt.push((*rid, *lid));
                    t_le.push((*rid, *lid));
                    f_le.push((*lid, *rid));
                }
                BinOp::Ge => {
                    t_le.push((*rid, *lid));
                    f_lt.push((*lid, *rid));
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
            lt_pairs: t_lt,
            nonzero: t_nz,
            not_both_zero: Vec::new(),
        },
        BoolFact::Refine {
            ivs: f_refs,
            le_pairs: f_le,
            lt_pairs: f_lt,
            nonzero: f_nz,
            not_both_zero: Vec::new(),
        },
    )
}

/// Sound power-of-2 butterfly tile descriptor (`ntt_forward`, `fwht_xor_1024`, etc.).
///
/// Inside `valid_blocks`, `tile_iv` is guaranteed to be an exact integer multiple of `stride`
/// in `[0, n_pow2 - stride]` where `stride = 2 * half` divides `n_pow2`. Therefore for any
/// inner index `0 <= k < half`:
/// - `tile_iv + k <= n_pow2 - half - 1 <= n_pow2 - 2`
/// - `(tile_iv + k) + half <= n_pow2 - 1`
struct ButterflyTile {
    n_pow2: i128,
    tile_iv: LocalId,
    /// `Some(len_iv)` when `stride == len_iv` and `half == len_iv >> 1`.
    outer_len_iv: Option<LocalId>,
    /// `Some(half_iv)` when `stride == half_iv << 1` and `half == half_iv`.
    outer_half_iv: Option<LocalId>,
    valid_blocks: HashSet<usize>,
}

fn is_vec_or_vec_ptr(ty: &MirType) -> bool {
    matches!(ty, MirType::Vec(_))
        || matches!(ty, MirType::Ptr(inner) if matches!(inner.as_ref(), MirType::Vec(_)))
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

#[allow(clippy::too_many_arguments)]
fn step_stmt(
    stmt: &MirStmtKind,
    block_idx: usize,
    state: &mut State,
    func: &MirFunction,
    tops: &[Option<Interval>],
    escaped: &HashSet<LocalId>,
    vec_aliases: &HashMap<LocalId, LocalId>,
    vec_elems: &mut HashMap<LocalId, Option<Interval>>,
    non_shrinking_vecs: &HashSet<LocalId>,
    eq_len_pairs: &HashMap<LocalId, Vec<(LocalId, Option<usize>)>>,
    vec_max_lens: &HashMap<LocalId, i128>,
    vec_elems_le_len: &mut HashMap<LocalId, Option<HashSet<LocalId>>>,
    butterfly_tiles: &[ButterflyTile],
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
            let val_le_targets: HashSet<LocalId> = match value {
                MirRValue::Use(MirValue::Local(x)) => non_shrinking_vecs
                    .iter()
                    .copied()
                    .filter(|&tv| state.has_le_vec_len(*x, tv))
                    .collect(),
                _ => HashSet::new(),
            };
            let rel_slot = vec_elems_le_len.entry(root).or_insert(None);
            *rel_slot = Some(match rel_slot.take() {
                None => val_le_targets,
                Some(mut cur) => {
                    cur.retain(|tv| val_le_targets.contains(tv));
                    cur
                }
            });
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
        // By Hoare logic (`{Inv_P} b := expr`), sign/positivity lower bounds (`>= 0`, `>= 1`)
        // and relational guards (`<`, `<=`, `!= 0`) currently holding in `state` remain valid
        // on the branch taken unless their local is overwritten. Storing sign-only lower bounds
        // (`hi = i128::MAX`) avoids worklist re-iteration when loop upper bounds widen.
        let snapshot_ambient = |st: &State| -> BoolFact {
            if func.locals.len() > 1024 {
                return BoolFact::top();
            }
            let mut ivs = Vec::new();
            for (idx, slot) in st.vars.iter().enumerate() {
                if ivs.len() >= 128 {
                    break;
                }
                if !func.locals.get(idx).is_some_and(|l| l.name.is_some()) {
                    continue;
                }
                let lid = LocalId(idx as u32);
                if escaped.contains(&lid) || st.add_const_src.contains_key(&lid) {
                    continue;
                }
                if let (Some(iv), Some(Some(top))) = (slot, tops.get(idx)) {
                    if top.lo < 0 && iv.lo >= 0 {
                        ivs.push((
                            lid,
                            Interval {
                                lo: iv.lo.min(1),
                                hi: i128::MAX,
                            },
                        ));
                    }
                }
            }
            BoolFact::Refine {
                ivs,
                le_pairs: st.le_pairs.clone(),
                lt_pairs: st.lt_pairs.clone(),
                nonzero: st.nonzero.clone(),
                not_both_zero: st.not_both_zero.clone(),
            }
        };
        let fact = match value {
            MirRValue::Use(MirValue::Const(MirConst::Bool(true))) => {
                (snapshot_ambient(state), BoolFact::Impossible)
            }
            MirRValue::Use(MirValue::Const(MirConst::Bool(false))) => {
                (BoolFact::Impossible, snapshot_ambient(state))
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
                let (ct, cf) = cmp_facts(*op, left, right, state, tops, escaped);
                let amb = snapshot_ambient(state);
                (BoolFact::and(&amb, &ct), BoolFact::and(&amb, &cf))
            }
            MirRValue::BinaryOp {
                op: op @ (BinOp::BitAnd | BinOp::BitOr),
                left: MirValue::Local(l),
                right: MirValue::Local(r),
            } => {
                let (lt, lf) = state
                    .bools
                    .get(l)
                    .cloned()
                    .unwrap_or_else(|| (BoolFact::top(), BoolFact::top()));
                let (rt, rf) = state
                    .bools
                    .get(r)
                    .cloned()
                    .unwrap_or_else(|| (BoolFact::top(), BoolFact::top()));
                if matches!(op, BinOp::BitAnd) {
                    (BoolFact::and(&lt, &rt), BoolFact::join(&lf, &rf))
                } else {
                    (BoolFact::join(&lt, &rt), BoolFact::and(&lf, &rf))
                }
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

    // Any write to an integer local prunes refinements mentioning `dest` while keeping disjoint facts.
    let prune_dest = |bf: &mut BoolFact| {
        if let BoolFact::Refine {
            ivs,
            le_pairs,
            lt_pairs,
            nonzero,
            not_both_zero,
        } = bf
        {
            ivs.retain(|(id, _)| id != dest);
            le_pairs.retain(|(a, b)| a != dest && b != dest);
            lt_pairs.retain(|(a, b)| a != dest && b != dest);
            nonzero.retain(|id| id != dest);
            not_both_zero.retain(|(a, b)| a != dest && b != dest);
        }
    };
    for (_, (t, f)) in state.bools.iter_mut() {
        prune_dest(t);
        prune_dest(f);
    }
    state.bools.retain(|_, (t, f)| !t.is_top() || !f.is_top());

    // Save relational provenance derived from RHS before clearing dest.
    let new_zero_equiv: Option<LocalId> = match value {
        MirRValue::Use(MirValue::Local(src)) if src != dest => Some(state.resolve_zero_root(*src)),
        MirRValue::UnaryOp {
            op: UnaryOp::Neg,
            operand: MirValue::Local(src),
        } if src != dest => Some(state.resolve_zero_root(*src)),
        MirRValue::BinaryOp {
            op: BinOp::Sub,
            left: MirValue::Const(MirConst::Int(0, _)),
            right: MirValue::Local(src),
        } if src != dest => Some(state.resolve_zero_root(*src)),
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
        MirRValue::Use(MirValue::Local(src)) if src != dest => Some(state.resolve_copy(*src)),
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
    let new_add_const_src: Option<(LocalId, i128)> = match value {
        MirRValue::Use(MirValue::Local(src)) if src != dest => {
            state.add_const_src.get(src).copied()
        }
        MirRValue::BinaryOp {
            op: BinOp::Add,
            left: MirValue::Local(b),
            right: MirValue::Const(MirConst::Int(c, _)),
        }
        | MirRValue::BinaryOp {
            op: BinOp::Add,
            left: MirValue::Const(MirConst::Int(c, _)),
            right: MirValue::Local(b),
        } if b != dest => {
            if let Some(&(root, c0)) = state.add_const_src.get(b) {
                if root != *dest {
                    c0.checked_add(*c).map(|sum| (root, sum))
                } else {
                    None
                }
            } else {
                let root = state.resolve_copy(*b);
                (root != *dest).then_some((root, *c))
            }
        }
        MirRValue::BinaryOp {
            op: BinOp::Sub,
            left: MirValue::Local(b),
            right: MirValue::Const(MirConst::Int(c, _)),
        } if b != dest => c.checked_neg().and_then(|nc| {
            if let Some(&(root, c0)) = state.add_const_src.get(b) {
                if root != *dest {
                    c0.checked_add(nc).map(|sum| (root, sum))
                } else {
                    None
                }
            } else {
                let root = state.resolve_copy(*b);
                (root != *dest).then_some((root, nc))
            }
        }),
        _ => None,
    };
    let new_half_of: Option<LocalId> = match value {
        MirRValue::Use(MirValue::Local(src)) if src != dest => state.half_of.get(src).copied(),
        MirRValue::BinaryOp {
            op: BinOp::Shr,
            left: MirValue::Local(src),
            right: MirValue::Const(MirConst::Int(1, _)),
        }
        | MirRValue::BinaryOp {
            op: BinOp::Div,
            left: MirValue::Local(src),
            right: MirValue::Const(MirConst::Int(2, _)),
        } if src != dest => {
            let non_neg =
                eval_value(&MirValue::Local(*src), state, tops).is_some_and(|iv| iv.lo >= 0);
            let root = state.resolve_copy(*src);
            (non_neg && root != *dest).then_some(root)
        }
        _ => None,
    };
    let new_double_of: Option<LocalId> = match value {
        MirRValue::Use(MirValue::Local(src)) if src != dest => state.double_of.get(src).copied(),
        MirRValue::BinaryOp {
            op: BinOp::Shl,
            left: MirValue::Local(src),
            right: MirValue::Const(MirConst::Int(1, _)),
        }
        | MirRValue::BinaryOp {
            op: BinOp::Mul,
            left: MirValue::Local(src),
            right: MirValue::Const(MirConst::Int(2, _)),
        }
        | MirRValue::BinaryOp {
            op: BinOp::Mul,
            left: MirValue::Const(MirConst::Int(2, _)),
            right: MirValue::Local(src),
        } if src != dest => {
            let root = state.resolve_copy(*src);
            (root != *dest).then_some(root)
        }
        MirRValue::BinaryOp {
            op: BinOp::Add,
            left: MirValue::Local(s1),
            right: MirValue::Local(s2),
        } if s1 != dest && state.resolve_copy(*s1) == state.resolve_copy(*s2) => {
            let root = state.resolve_copy(*s1);
            (root != *dest).then_some(root)
        }
        _ => None,
    };
    let new_const_div_by: Option<(i128, LocalId)> = match value {
        MirRValue::Use(MirValue::Local(src)) if src != dest => state.const_div_by.get(src).copied(),
        MirRValue::BinaryOp {
            op: BinOp::Div,
            left,
            right: MirValue::Local(src),
        } if src != dest => {
            let n_opt = eval_value(left, state, tops)
                .filter(|iv| iv.lo == iv.hi && iv.lo > 0)
                .map(|iv| iv.lo);
            let root = state.resolve_copy(*src);
            n_opt.filter(|_| root != *dest).map(|n| (n, root))
        }
        _ => None,
    };
    let new_sum_src: Option<(LocalId, LocalId)> = match value {
        MirRValue::Use(MirValue::Local(src)) if src != dest => state.sum_src.get(src).copied(),
        MirRValue::BinaryOp {
            op: BinOp::Add,
            left: MirValue::Local(a),
            right: MirValue::Local(b),
        } if a != dest && b != dest => {
            let ra = state.resolve_copy(*a);
            let rb = state.resolve_copy(*b);
            (ra != *dest && rb != *dest).then_some((ra, rb))
        }
        _ => None,
    };
    let new_diff_src: Option<(LocalId, LocalId)> = match value {
        MirRValue::Use(MirValue::Local(src)) if src != dest => state.diff_src.get(src).copied(),
        MirRValue::BinaryOp {
            op: BinOp::Sub,
            left: MirValue::Local(a),
            right: MirValue::Local(b),
        } if a != dest && b != dest => {
            let ra = state.resolve_copy(*a);
            let rb = state.resolve_copy(*b);
            (ra != *dest && rb != *dest).then_some((ra, rb))
        }
        _ => None,
    };
    let mut new_le_vec: Vec<LocalId> = Vec::new();
    let mut new_lt_vec: Vec<LocalId> = Vec::new();
    let mut midpoint_lt_hi: Option<(i128, LocalId)> = None;
    match value {
        MirRValue::Use(MirValue::Local(src))
        | MirRValue::Cast {
            value: MirValue::Local(src),
            ..
        } if src != dest => {
            let sr = state.resolve_copy(*src);
            for &(x, v) in &state.le_vec_len {
                if (x == *src || state.resolve_copy(x) == sr) && !new_le_vec.contains(&v) {
                    new_le_vec.push(v);
                }
            }
            for &(x, v) in &state.lt_vec_len {
                if (x == *src || state.resolve_copy(x) == sr) && !new_lt_vec.contains(&v) {
                    new_lt_vec.push(v);
                }
            }
        }
        MirRValue::IndexAccess {
            base: MirValue::Local(vid),
            ..
        } => {
            let root = resolve_vec_root(*vid, vec_aliases);
            if let Some(Some(tvs)) = vec_elems_le_len.get(&root) {
                for &tv in tvs {
                    if !new_le_vec.contains(&tv) {
                        new_le_vec.push(tv);
                    }
                }
            }
        }
        MirRValue::Len(place) if place.projections.is_empty() => {
            let root = resolve_vec_root(place.local, vec_aliases);
            if non_shrinking_vecs.contains(&root) {
                if !new_le_vec.contains(&root) {
                    new_le_vec.push(root);
                }
                if let Some(eqs) = eq_len_pairs.get(&root) {
                    for &(eq_v, excl_bi) in eqs {
                        if excl_bi != Some(block_idx) && !new_le_vec.contains(&eq_v) {
                            new_le_vec.push(eq_v);
                        }
                    }
                }
            }
        }
        MirRValue::BinaryOp {
            op: BinOp::Add,
            left,
            right,
        } => {
            // `x + 1` where `x < len(v)` => `x + 1 <= len(v)`.
            let plus_one_src = match (left, right) {
                (MirValue::Local(x), MirValue::Const(MirConst::Int(1, _))) if x != dest => Some(*x),
                (MirValue::Const(MirConst::Int(1, _)), MirValue::Local(x)) if x != dest => Some(*x),
                _ => None,
            };
            if let Some(x) = plus_one_src {
                let xr = state.resolve_copy(x);
                for &(y, v) in &state.lt_vec_len {
                    if (y == x || state.resolve_copy(y) == xr) && !new_le_vec.contains(&v) {
                        new_le_vec.push(v);
                    }
                }
            }
            // Binary-search midpoint `lo + (hi - lo) / 2` where `0 <= lo < hi` => `lo <= mid < hi`!
            if let (MirValue::Local(l1), MirValue::Local(l2)) = (left, right) {
                let check_mid = |lo_cand: LocalId, half_cand: LocalId| -> Option<(i128, LocalId)> {
                    let lo_r = state.resolve_copy(lo_cand);
                    let h_r = state.resolve_copy(half_cand);
                    let &d_id = state
                        .half_of
                        .get(&half_cand)
                        .or_else(|| state.half_of.get(&h_r))?;
                    let d_r = state.resolve_copy(d_id);
                    let &(hi_r, sub_lo_r) = state
                        .diff_src
                        .get(&d_id)
                        .or_else(|| state.diff_src.get(&d_r))?;
                    if sub_lo_r == lo_r && hi_r != *dest && state.has_lt(lo_r, hi_r) {
                        if let Some(lo_iv) = eval_value(&MirValue::Local(lo_cand), state, tops) {
                            if lo_iv.lo >= 0 {
                                return Some((lo_iv.lo, hi_r));
                            }
                        }
                    }
                    None
                };
                if let Some((lo_lo, hi_r)) = check_mid(*l1, *l2).or_else(|| check_mid(*l2, *l1)) {
                    midpoint_lt_hi = Some((lo_lo, hi_r));
                    for &(y, v) in &state.le_vec_len {
                        if y == hi_r || state.resolve_copy(y) == hi_r {
                            if !new_lt_vec.contains(&v) {
                                new_lt_vec.push(v);
                            }
                            if !new_le_vec.contains(&v) {
                                new_le_vec.push(v);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }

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
                let is_bstr = func.locals.get(vid.0 as usize).is_some_and(
                    |l| matches!(&l.ty, MirType::Struct(s) if s.as_ref() == "BuildString"),
                );
                if is_bstr {
                    Interval { lo: 0, hi: 255 }.clamp(dest_top)
                } else {
                    let root = resolve_vec_root(*vid, vec_aliases);
                    vec_elems
                        .get(&root)
                        .copied()
                        .flatten()
                        .unwrap_or(dest_top)
                        .clamp(dest_top)
                }
            } else {
                dest_top
            };
            (iv, None)
        }
        MirRValue::Len(place) if place.projections.is_empty() => {
            let root = resolve_vec_root(place.local, vec_aliases);
            let iv = vec_max_lens
                .get(&root)
                .map(|&max_l| Interval { lo: 0, hi: max_l }.clamp(dest_top))
                .unwrap_or_else(|| {
                    Interval {
                        lo: 0,
                        hi: dest_top.hi,
                    }
                    .clamp(dest_top)
                });
            (iv, None)
        }
        MirRValue::BinaryOp { op, left, right } => {
            if let Some((sz, signed)) = preferred_int_ty(left, right, func) {
                if let (Some(bounds), Some(lv), Some(rv)) = (
                    int_type_bounds(sz, signed),
                    eval_value(left, state, tops),
                    eval_value(right, state, tops),
                ) {
                    let (mut res, mut safe) = eval_binop(*op, lv, rv, sz, signed, bounds);
                    // Relational subtraction lower bound: if `right < left` then `left - right >= 1`
                    // (and if `right <= left` then `left - right >= 0`). Essential for binary search
                    // midpoints `lo + (hi - lo) / 2` so `hi - lo >= 1` stays non-negative and shiftable.
                    if matches!(op, BinOp::Sub) {
                        if let (MirValue::Local(lid), MirValue::Local(rid)) = (left, right) {
                            let min_diff = if state.has_lt(*rid, *lid) {
                                Some(1i128)
                            } else if state.has_le(*rid, *lid) {
                                Some(0i128)
                            } else {
                                None
                            };
                            if let Some(md) = min_diff {
                                if res.lo < md && md <= res.hi {
                                    res.lo = md;
                                }
                                if safe.is_none()
                                    && lv.lo >= 0
                                    && rv.lo >= 0
                                    && lv.hi.checked_sub(rv.lo).is_some_and(|hi| hi <= bounds.hi)
                                {
                                    res = Interval {
                                        lo: md,
                                        hi: lv.hi - rv.lo,
                                    };
                                    safe = Some(SafeOp::PlainArith);
                                }
                            }
                        }
                    }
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
                    // Reciprocal stride bound: for `big_n >= 2`, `0 <= k < half`, and `half == len / 2`
                    // with `step == big_n / len`, we have `0 <= k * step <= (big_n / 2) - 1`.
                    if matches!(op, BinOp::Mul) && lv.lo >= 0 && rv.lo >= 0 {
                        let check_recip = |k_val: &MirValue, s_val: &MirValue| -> Option<i128> {
                            let (MirValue::Local(kid), MirValue::Local(sid)) = (k_val, s_val)
                            else {
                                return None;
                            };
                            let s_root = state.resolve_copy(*sid);
                            let &(big_n, len_id) = state
                                .const_div_by
                                .get(sid)
                                .or_else(|| state.const_div_by.get(&s_root))?;
                            if big_n < 2 {
                                return None;
                            }
                            let len_root = state.resolve_copy(len_id);
                            let k_lt_half = state.half_of.iter().any(|(&half_id, &h_src)| {
                                state.resolve_copy(h_src) == len_root && state.has_lt(*kid, half_id)
                            });
                            if k_lt_half {
                                Some((big_n / 2) - 1)
                            } else {
                                None
                            }
                        };
                        if let Some(max_hi) =
                            check_recip(left, right).or_else(|| check_recip(right, left))
                        {
                            if let Some(tight) = res.intersect(Interval { lo: 0, hi: max_hi }) {
                                res = tight;
                            }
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
                        // Monotone sum domination + Butterfly power-of-2 tile bounds.
                        if let (MirValue::Local(lid), MirValue::Local(rid)) = (left, right) {
                            let la = state.resolve_copy(*lid);
                            let rb = state.resolve_copy(*rid);
                            let has_le = |x: LocalId, y: LocalId| -> bool {
                                x == y
                                    || state.le_pairs.iter().any(|&(p, q)| {
                                        state.resolve_copy(p) == x && state.resolve_copy(q) == y
                                    })
                            };
                            for (&sum_id, &(sa, sb)) in &state.sum_src {
                                let Some(Some(s_iv)) = state.vars.get(sum_id.0 as usize).copied()
                                else {
                                    continue;
                                };
                                for (x1, x2, y1, y2) in [(la, rb, sa, sb), (rb, la, sa, sb)] {
                                    if x1 == y1 && x2 == y2 {
                                        if let Some(t) = res.intersect(s_iv) {
                                            res = t;
                                        }
                                    } else if x2 == y2 && state.has_lt(x1, y1) {
                                        if let Some(hi) = s_iv.hi.checked_sub(1) {
                                            if let Some(t) =
                                                res.intersect(Interval { lo: i128::MIN, hi })
                                            {
                                                res = t;
                                            }
                                        }
                                    } else if x2 == y2 && has_le(x1, y1) {
                                        if let Some(t) = res.intersect(Interval {
                                            lo: i128::MIN,
                                            hi: s_iv.hi,
                                        }) {
                                            res = t;
                                        }
                                    }
                                }
                            }
                            if lv.lo >= 0 && rv.lo >= 0 {
                                for bt in butterfly_tiles {
                                    if !bt.valid_blocks.contains(&block_idx) || bt.n_pow2 < 2 {
                                        continue;
                                    }
                                    let is_valid_half = |hid: LocalId| -> bool {
                                        let hroot = state.resolve_copy(hid);
                                        if let Some(len_iv) = bt.outer_len_iv {
                                            state
                                                .half_of
                                                .get(&hid)
                                                .or_else(|| state.half_of.get(&hroot))
                                                .is_some_and(|&src| {
                                                    state.resolve_copy(src)
                                                        == state.resolve_copy(len_iv)
                                                })
                                        } else if let Some(half_iv) = bt.outer_half_iv {
                                            hroot == state.resolve_copy(half_iv)
                                        } else {
                                            false
                                        }
                                    };
                                    let is_k_below_half = |kid: LocalId| -> bool {
                                        state.lt_pairs.iter().any(|&(a, b)| {
                                            state.resolve_copy(a) == state.resolve_copy(kid)
                                                && is_valid_half(b)
                                        })
                                    };
                                    let tile_root = state.resolve_copy(bt.tile_iv);
                                    // Case 1: `tile_iv + k` -> `[0, n_pow2 - 2]`.
                                    if (la == tile_root && is_k_below_half(rb))
                                        || (rb == tile_root && is_k_below_half(la))
                                    {
                                        if let Some(t) = res.intersect(Interval {
                                            lo: 0,
                                            hi: bt.n_pow2 - 2,
                                        }) {
                                            res = t;
                                        }
                                    }
                                    // Case 2: `(tile_iv + k) + half` -> `[0, n_pow2 - 1]`.
                                    let is_tile_plus_k = |sid: LocalId| -> bool {
                                        let sroot = state.resolve_copy(sid);
                                        state
                                            .sum_src
                                            .get(&sid)
                                            .or_else(|| state.sum_src.get(&sroot))
                                            .is_some_and(|&(a, b)| {
                                                let ar = state.resolve_copy(a);
                                                let br = state.resolve_copy(b);
                                                (ar == tile_root && is_k_below_half(br))
                                                    || (br == tile_root && is_k_below_half(ar))
                                            })
                                    };
                                    if (is_tile_plus_k(*lid) && is_valid_half(*rid))
                                        || (is_tile_plus_k(*rid) && is_valid_half(*lid))
                                    {
                                        if let Some(t) = res.intersect(Interval {
                                            lo: 0,
                                            hi: bt.n_pow2 - 1,
                                        }) {
                                            res = t;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Relational refinement: if `(src << k) / rhs` where `0 <= src <= rhs` and `rhs > 0`,
                    // then `0 <= (src << k) / rhs <= (1 << k)`.
                    if matches!(op, BinOp::Div) && rv.lo > 0 && lv.lo >= 0 {
                        if let (MirValue::Local(lid), MirValue::Local(rid)) = (left, right) {
                            if let Some(&(src, k)) = state.shift_src.get(lid) {
                                let src_root = state.resolve_copy(src);
                                let rid_root = state.resolve_copy(*rid);
                                let is_le = state.le_pairs.iter().any(|&(a, b)| {
                                    let ar = state.resolve_copy(a);
                                    let br = state.resolve_copy(b);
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

    let mut safe_op = safe_op;
    let mut clamped_next = next_iv.clamp(dest_top);
    if let Some((lo_lo, hi_r)) = midpoint_lt_hi {
        if let Some(Some(hi_iv)) = state.vars.get(hi_r.0 as usize) {
            if let Some(max_mid) = hi_iv.hi.checked_sub(1) {
                if let Some(tight) = clamped_next.intersect(Interval {
                    lo: lo_lo,
                    hi: max_mid,
                }) {
                    clamped_next = tight.clamp(dest_top);
                }
                if safe_op.is_none() && lo_lo >= 0 && max_mid <= dest_top.hi {
                    safe_op = Some(SafeOp::PlainArith);
                }
            }
        }
    }
    state.vars[dest_idx] = Some(clamped_next);
    if let Some(ze) = new_zero_equiv {
        state.zero_equiv.insert(*dest, ze);
    }
    if let Some(ss) = new_shift_src {
        state.shift_src.insert(*dest, ss);
    }
    if let Some(ds) = new_div_src {
        state.div_src.insert(*dest, ds);
    }
    if let Some(ac) = new_add_const_src {
        state.add_const_src.insert(*dest, ac);
    }
    if let Some(ho) = new_half_of {
        state.half_of.insert(*dest, ho);
    }
    if let Some(do_src) = new_double_of {
        state.double_of.insert(*dest, do_src);
    }
    if let Some(cdb) = new_const_div_by {
        state.const_div_by.insert(*dest, cdb);
    }
    if let Some(sum_s) = new_sum_src {
        state.sum_src.insert(*dest, sum_s);
    }
    if let Some(co) = new_copy_of {
        state.copy_of.insert(*dest, co);
    }
    if let Some(ds) = new_diff_src {
        state.diff_src.insert(*dest, ds);
    }
    if state.vars[dest_idx].is_some_and(|iv| iv.lo >= 0) {
        if let Some((_, hi_r)) = midpoint_lt_hi {
            if !state.lt_pairs.contains(&(*dest, hi_r)) {
                state.lt_pairs.push((*dest, hi_r));
            }
            if !state.le_pairs.contains(&(*dest, hi_r)) {
                state.le_pairs.push((*dest, hi_r));
            }
        }
        for v in new_le_vec {
            if !state.le_vec_len.contains(&(*dest, v)) {
                state.le_vec_len.push((*dest, v));
            }
        }
        for v in new_lt_vec {
            if !state.lt_vec_len.contains(&(*dest, v)) {
                state.lt_vec_len.push((*dest, v));
            }
        }
    }
    if let Some(slot) = record {
        *slot = safe_op;
    }
}

/// Detect sound power-of-2 butterfly tile loop nests (`ntt_forward`, `fwht_xor_1024`, etc.).
fn compute_butterfly_tiles(
    blocks: &[MirBlock],
    block_index: &HashMap<u32, usize>,
    backedges: &HashSet<(usize, usize)>,
    escaped: &HashSet<LocalId>,
) -> Vec<ButterflyTile> {
    let mut out = Vec::new();
    let n = blocks.len();
    if n == 0 || backedges.is_empty() {
        return out;
    }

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

    // Simple constant propagation for positive power-of-2 limits like `n = 1024`.
    let mut single_const: HashMap<LocalId, Option<i128>> = HashMap::new();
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
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
            single_const.insert(*d, None);
        }
    }
    let eval_const = |v: &MirValue| -> Option<i128> {
        match v {
            MirValue::Const(MirConst::Int(c, _)) => Some(*c),
            MirValue::Const(MirConst::Uint(c, _)) => i128::try_from(*c).ok(),
            MirValue::Local(id) => single_const.get(id).copied().flatten(),
            _ => None,
        }
    };

    let mut header_backs: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(src, hdr) in backedges {
        header_backs.entry(hdr).or_default().push(src);
    }
    let mut natural_loops: HashMap<usize, (usize, HashSet<usize>)> = HashMap::new();
    for (&hdr, srcs) in &header_backs {
        if srcs.len() != 1 {
            continue;
        }
        let back_src = srcs[0];
        let mut body: HashSet<usize> = HashSet::new();
        body.insert(hdr);
        let mut stack = Vec::new();
        if body.insert(back_src) {
            stack.push(back_src);
        }
        while let Some(u) = stack.pop() {
            for &p in &preds[u] {
                if body.insert(p) {
                    stack.push(p);
                }
            }
        }
        natural_loops.insert(hdr, (back_src, body));
    }

    let find_const_init = |var: LocalId, hdr: usize, body: &HashSet<usize>| -> Option<i128> {
        let non_loop_preds: Vec<usize> = preds[hdr]
            .iter()
            .copied()
            .filter(|p| !body.contains(p))
            .collect();
        if non_loop_preds.is_empty() {
            return None;
        }
        let mut init_val: Option<i128> = None;
        for &p in &non_loop_preds {
            let mut last_c: Option<i128> = None;
            for st in &blocks[p].stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if *dest == var {
                        last_c = match value {
                            MirRValue::Use(v) => eval_const(v),
                            _ => None,
                        };
                    }
                }
            }
            let c = last_c?;
            match init_val {
                None => init_val = Some(c),
                Some(prev) if prev != c => return None,
                _ => {}
            }
        }
        init_val
    };

    // Find outer power-of-2 doubling loops: `outer_iv` starts at `c0 >= 1` (power of 2),
    // guarded by `outer_iv <= N` or `outer_iv < N` (with `N >= 2` power of 2), and modified in `outer_body`
    // ONLY at `outer_back` by doubling (`outer_iv << 1`, `outer_iv * 2`, `outer_iv + outer_iv`, or copy thereof).
    struct OuterPow2Loop {
        hdr: usize,
        back_src: usize,
        body: HashSet<usize>,
        iv: LocalId,
        init: i128,
        guard_op: BinOp,
        limit_pow2: i128,
        /// Locals assigned once per outer iteration to `iv << 1` / `iv * 2` / `iv + iv`.
        doubled_locals: HashSet<LocalId>,
    }

    let mut outer_loops = Vec::new();
    for (&hdr, (back_src, body)) in &natural_loops {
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
                    if let Some(lim) = eval_const(right) {
                        if lim >= 2 && (lim as u128).is_power_of_two() {
                            guard = Some((*iv, *op, lim));
                        }
                    }
                }
            }
        }
        let Some((iv, guard_op, limit_pow2)) = guard else {
            continue;
        };
        let Some(init) = find_const_init(iv, hdr, body) else {
            continue;
        };
        if init < 1 || !(init as u128).is_power_of_two() || init > limit_pow2 {
            continue;
        }
        // Collect locals in `body` defined strictly as `2 * iv` (and not overwritten with anything else).
        let mut doubled_cand: HashMap<LocalId, bool> = HashMap::new();
        for &bi in body {
            for st in &blocks[bi].stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if *dest == iv {
                        continue;
                    }
                    let is_dbl = match value {
                        MirRValue::BinaryOp {
                            op: BinOp::Shl,
                            left: MirValue::Local(l),
                            right: MirValue::Const(MirConst::Int(1, _)),
                        } if *l == iv => true,
                        MirRValue::BinaryOp {
                            op: BinOp::Mul,
                            left: MirValue::Local(l),
                            right: MirValue::Const(MirConst::Int(2, _)),
                        }
                        | MirRValue::BinaryOp {
                            op: BinOp::Mul,
                            left: MirValue::Const(MirConst::Int(2, _)),
                            right: MirValue::Local(l),
                        } if *l == iv => true,
                        MirRValue::BinaryOp {
                            op: BinOp::Add,
                            left: MirValue::Local(l1),
                            right: MirValue::Local(l2),
                        } if *l1 == iv && *l2 == iv => true,
                        MirRValue::Use(MirValue::Local(src))
                            if doubled_cand.get(src) == Some(&true) =>
                        {
                            true
                        }
                        _ => false,
                    };
                    match doubled_cand.get_mut(dest) {
                        None => {
                            doubled_cand.insert(*dest, is_dbl);
                        }
                        Some(slot) => {
                            if !is_dbl {
                                *slot = false;
                            }
                        }
                    }
                }
            }
            if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
                doubled_cand.insert(*d, false);
            }
        }
        let doubled_locals: HashSet<LocalId> = doubled_cand
            .into_iter()
            .filter_map(|(k, ok)| ok.then_some(k))
            .collect();

        // Check `iv` is written ONLY in `*back_src` and updated to `2 * iv`.
        let mut iv_ok = false;
        let mut iv_bad = false;
        for &bi in body {
            for st in &blocks[bi].stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if *dest == iv {
                        if bi != *back_src || iv_ok {
                            iv_bad = true;
                            break;
                        }
                        let step_dbl = match value {
                            MirRValue::Use(MirValue::Local(t)) => doubled_locals.contains(t),
                            MirRValue::BinaryOp {
                                op: BinOp::Shl,
                                left: MirValue::Local(l),
                                right: MirValue::Const(MirConst::Int(1, _)),
                            } if *l == iv => true,
                            MirRValue::BinaryOp {
                                op: BinOp::Mul,
                                left: MirValue::Local(l),
                                right: MirValue::Const(MirConst::Int(2, _)),
                            } if *l == iv => true,
                            MirRValue::BinaryOp {
                                op: BinOp::Add,
                                left: MirValue::Local(l1),
                                right: MirValue::Local(l2),
                            } if *l1 == iv && *l2 == iv => true,
                            _ => false,
                        };
                        if step_dbl {
                            iv_ok = true;
                        } else {
                            iv_bad = true;
                        }
                    }
                }
            }
            if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
                if *d == iv {
                    iv_bad = true;
                }
            }
        }
        if iv_ok && !iv_bad {
            outer_loops.push(OuterPow2Loop {
                hdr,
                back_src: *back_src,
                body: body.clone(),
                iv,
                init,
                guard_op,
                limit_pow2,
                doubled_locals,
            });
        }
    }

    // Match middle tile loops nested inside each `OuterPow2Loop`.
    for outer in &outer_loops {
        for (&tile_hdr, (tile_back, tile_body)) in &natural_loops {
            if tile_hdr == outer.hdr
                || !outer.body.contains(&tile_hdr)
                || tile_body.contains(&outer.hdr)
                || tile_body.contains(&outer.back_src)
            {
                continue;
            }
            let Some(MirTerminator::If {
                cond: MirValue::Local(cond_id),
                then_block,
                else_block,
            }) = &blocks[tile_hdr].terminator
            else {
                continue;
            };
            let then_in = block_index
                .get(&then_block.0)
                .is_some_and(|ti| tile_body.contains(ti));
            let else_in = block_index
                .get(&else_block.0)
                .is_some_and(|ti| tile_body.contains(ti));
            if !(then_in && !else_in) {
                continue;
            }
            let mut tile_guard: Option<(LocalId, i128)> = None;
            for st in &blocks[tile_hdr].stmts {
                if let MirStmtKind::Assign {
                    dest,
                    value:
                        MirRValue::BinaryOp {
                            op: BinOp::Lt,
                            left: MirValue::Local(tiv),
                            right,
                        },
                } = &st.kind
                {
                    if dest == cond_id && !escaped.contains(tiv) {
                        if let Some(n_lim) = eval_const(right) {
                            if n_lim == outer.limit_pow2 {
                                tile_guard = Some((*tiv, n_lim));
                            }
                        }
                    }
                }
            }
            let Some((tile_iv, n_pow2)) = tile_guard else {
                continue;
            };
            if find_const_init(tile_iv, tile_hdr, tile_body) != Some(0) {
                continue;
            }
            // Check `tile_iv` is incremented ONLY at `*tile_back` by `stride`:
            // - Mode A (`outer.init >= 2`, `outer.guard_op == Le` or `Lt`, `stride == outer.iv`)
            // - Mode B (`outer.guard_op == Lt`, `stride in outer.doubled_locals`, so `stride == 2 * outer.iv <= n_pow2`)
            let mut stride_mode: Option<(Option<LocalId>, Option<LocalId>)> = None;
            let mut tile_bad = false;
            for &bi in tile_body {
                let mut add_stride_tmp: HashMap<LocalId, LocalId> = HashMap::new();
                for st in &blocks[bi].stmts {
                    if let MirStmtKind::Assign { dest, value } = &st.kind {
                        if let MirRValue::BinaryOp {
                            op: BinOp::Add,
                            left: MirValue::Local(l),
                            right: MirValue::Local(r),
                        } = value
                        {
                            if *l == tile_iv {
                                add_stride_tmp.insert(*dest, *r);
                            } else if *r == tile_iv {
                                add_stride_tmp.insert(*dest, *l);
                            }
                        }
                        if *dest == tile_iv {
                            if bi != *tile_back || stride_mode.is_some() {
                                tile_bad = true;
                                break;
                            }
                            let step_var = match value {
                                MirRValue::Use(MirValue::Local(t)) => {
                                    add_stride_tmp.get(t).copied()
                                }
                                MirRValue::BinaryOp {
                                    op: BinOp::Add,
                                    left: MirValue::Local(l),
                                    right: MirValue::Local(r),
                                } if *l == tile_iv => Some(*r),
                                MirRValue::BinaryOp {
                                    op: BinOp::Add,
                                    left: MirValue::Local(l),
                                    right: MirValue::Local(r),
                                } if *r == tile_iv => Some(*l),
                                _ => None,
                            };
                            if let Some(sv) = step_var {
                                if sv == outer.iv && outer.init >= 2 {
                                    stride_mode = Some((Some(outer.iv), None));
                                } else if outer.doubled_locals.contains(&sv)
                                    && matches!(outer.guard_op, BinOp::Lt)
                                {
                                    stride_mode = Some((None, Some(outer.iv)));
                                } else {
                                    tile_bad = true;
                                }
                            } else {
                                tile_bad = true;
                            }
                        }
                    }
                }
                if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
                    if *d == tile_iv {
                        tile_bad = true;
                    }
                }
            }
            if tile_bad {
                continue;
            }
            if let Some((outer_len_iv, outer_half_iv)) = stride_mode {
                let mut valid_blocks = tile_body.clone();
                valid_blocks.remove(tile_back);
                if !valid_blocks.is_empty() {
                    out.push(ButterflyTile {
                        n_pow2,
                        tile_iv,
                        outer_len_iv,
                        outer_half_iv,
                        valid_blocks,
                    });
                }
            }
        }
    }

    out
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
                let is_bstr =
                    |ty: &MirType| matches!(ty, MirType::Struct(s) if s.as_ref() == "BuildString");
                let is_vec_like = func.locals.get(dest.0 as usize).is_some_and(|l| {
                    matches!(l.ty, MirType::Vec(_))
                        || matches!(&l.ty, MirType::Ptr(inner) if matches!(inner.as_ref(), MirType::Vec(_)))
                        || is_bstr(&l.ty)
                        || matches!(&l.ty, MirType::Ptr(inner) if is_bstr(inner.as_ref()))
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
    ret_summaries: &HashMap<String, Option<Interval>>,
    leaf_fns: &HashMap<String, &MirFunction>,
    tops: &[Option<Interval>],
    escaped: &HashSet<LocalId>,
    prev_block_in: Option<&[Option<State>]>,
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

    // Collect single-assignment expressions per local across blocks for constant propagation of limits/inits.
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
    let mut single_const_assign: HashMap<LocalId, Option<i128>> = HashMap::new();
    for _pass in 0..4 {
        let eval_v = |v: &MirValue, map: &HashMap<LocalId, Option<i128>>| -> Option<i128> {
            match v {
                MirValue::Const(MirConst::Int(c, _)) => Some(*c),
                MirValue::Const(MirConst::Uint(c, _)) => i128::try_from(*c).ok(),
                MirValue::Local(id) => map.get(id).copied().flatten(),
                _ => None,
            }
        };
        for (&dest, rhs_opt) in &single_rhs {
            if single_const_assign.get(&dest).copied().flatten().is_some() {
                continue;
            }
            let Some(rhs) = rhs_opt else {
                single_const_assign.insert(dest, None);
                continue;
            };
            let cval = match rhs {
                MirRValue::Use(v) => eval_v(v, &single_const_assign),
                MirRValue::BinaryOp { op, left, right } => {
                    if let (Some(lv), Some(rv)) = (
                        eval_v(left, &single_const_assign),
                        eval_v(right, &single_const_assign),
                    ) {
                        match op {
                            BinOp::Add => lv.checked_add(rv),
                            BinOp::Sub => lv.checked_sub(rv),
                            BinOp::Mul => lv.checked_mul(rv),
                            BinOp::Shl if (0..63).contains(&rv) => lv.checked_shl(rv as u32),
                            _ => None,
                        }
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if cval.is_some() {
                single_const_assign.insert(dest, cval);
            }
        }
    }

    let mut single_upper_bound: HashMap<LocalId, Option<i128>> = HashMap::new();
    for _pass in 0..4 {
        let eval_hi = |v: &MirValue, map: &HashMap<LocalId, Option<i128>>| -> Option<i128> {
            match v {
                MirValue::Const(MirConst::Int(c, _)) => Some(*c),
                MirValue::Const(MirConst::Uint(c, _)) => i128::try_from(*c).ok(),
                MirValue::Local(id) => single_const_assign
                    .get(id)
                    .copied()
                    .flatten()
                    .or_else(|| map.get(id).copied().flatten()),
                _ => None,
            }
        };
        for (&dest, rhs_opt) in &single_rhs {
            if single_upper_bound.get(&dest).copied().flatten().is_some() {
                continue;
            }
            let Some(rhs) = rhs_opt else {
                single_upper_bound.insert(dest, None);
                continue;
            };
            let uval = match rhs {
                MirRValue::Use(v) => eval_hi(v, &single_upper_bound),
                MirRValue::BinaryOp {
                    op: BinOp::BitAnd,
                    left,
                    right,
                } => match (
                    eval_hi(left, &single_upper_bound),
                    eval_hi(right, &single_upper_bound),
                ) {
                    (_, Some(m)) if m >= 0 => Some(m),
                    (Some(m), _) if m >= 0 => Some(m),
                    _ => None,
                },
                MirRValue::BinaryOp {
                    op: BinOp::Rem,
                    right,
                    ..
                } => eval_hi(right, &single_upper_bound)
                    .filter(|&m| m >= 1)
                    .map(|m| m - 1),
                MirRValue::BinaryOp {
                    op: BinOp::Add,
                    left,
                    right,
                } => eval_hi(left, &single_upper_bound)
                    .zip(eval_hi(right, &single_upper_bound))
                    .and_then(|(a, b)| a.checked_add(b)),
                _ => None,
            };
            if uval.is_some() {
                single_upper_bound.insert(dest, uval);
            }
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
                if let Some(Some(u)) = single_upper_bound.get(id) {
                    return Some(*u);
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

    // Helper: find constant init of `var` right before entering `hdr`.
    // Returns `(init_const, is_direct_preheader_reset)`.
    let find_init_before_loop = |var: LocalId,
                                 hdr: usize,
                                 body: &HashSet<usize>|
     -> Option<(i128, bool)> {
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
                                MirRValue::Use(MirValue::Local(id)) => {
                                    single_const_assign.get(id).copied().flatten()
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
                    return Some((c, true));
                }
            }
        }
        // Case 2: `var` is assigned ONLY ONCE outside `body`, in a block outside all enclosing loops.
        let mut outside_c: Option<i128> = None;
        let mut outside_assigns = 0usize;
        let mut outside_blk = 0usize;
        for (bi, b) in blocks.iter().enumerate() {
            if body.contains(&bi) {
                continue;
            }
            for st in &b.stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if *dest == var {
                        outside_assigns += 1;
                        outside_blk = bi;
                        outside_c = match value {
                            MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => Some(*c),
                            MirRValue::Use(MirValue::Const(MirConst::Uint(c, _))) => {
                                i128::try_from(*c).ok()
                            }
                            MirRValue::Use(MirValue::Local(id)) => {
                                single_const_assign.get(id).copied().flatten()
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
            // Ensure the single outside assignment itself is not inside an enclosing loop that skips resetting.
            let in_enclosing = natural_loops.iter().any(|(&ohdr, obody)| {
                ohdr != hdr && obody.contains(&hdr) && obody.contains(&outside_blk)
            });
            if !in_enclosing {
                return outside_c.map(|c| (c, false));
            }
        }
        None
    };

    // First pass: compute `max_trips` per single-backedge loop header `hdr`.
    let mut header_info: HashMap<usize, (LocalId, usize, i128)> = HashMap::new();
    for (&hdr, srcs) in &header_backs {
        if srcs.len() != 1 {
            continue;
        }
        let back_src = srcs[0];
        let Some(body) = natural_loops.get(&hdr) else {
            continue;
        };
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
        let mut countdown_guard: Option<(LocalId, BinOp, i128)> = None;
        for st in &blocks[hdr].stmts {
            if let MirStmtKind::Assign {
                dest,
                value:
                    MirRValue::BinaryOp {
                        op,
                        left: MirValue::Local(iv),
                        right,
                    },
            } = &st.kind
            {
                if dest == cond_id && !escaped.contains(iv) {
                    match op {
                        BinOp::Lt | BinOp::Le => {
                            if let Some(lim_hi) = const_or_param_hi(right) {
                                guard = Some((*iv, *op, lim_hi));
                            }
                        }
                        BinOp::Gt | BinOp::Ge => {
                            if let MirValue::Const(MirConst::Int(lo_c, _)) = right {
                                countdown_guard = Some((*iv, *op, *lo_c));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some((cd_iv, cd_op, lo_c)) = countdown_guard {
            if let Some((iv0, _)) = find_init_before_loop(cd_iv, hdr, body) {
                let min_after_dec = match cd_op {
                    BinOp::Gt => lo_c,
                    BinOp::Ge => lo_c.saturating_sub(1),
                    _ => lo_c,
                };
                if iv0 >= min_after_dec {
                    let mut sub1_ok = false;
                    let mut bad_cd = false;
                    for &bi in body {
                        let mut sub1_tmps: HashSet<LocalId> = HashSet::new();
                        for st in &blocks[bi].stmts {
                            if let MirStmtKind::Assign { dest, value } = &st.kind {
                                if let MirRValue::BinaryOp {
                                    op: BinOp::Sub,
                                    left: MirValue::Local(l),
                                    right: MirValue::Const(MirConst::Int(1, _)),
                                } = value
                                {
                                    if *l == cd_iv {
                                        sub1_tmps.insert(*dest);
                                    }
                                }
                                if *dest == cd_iv {
                                    if bi != back_src {
                                        bad_cd = true;
                                    } else if matches!(
                                        value,
                                        MirRValue::Use(MirValue::Local(t)) if sub1_tmps.contains(t)
                                    ) || sub1_tmps.contains(dest)
                                    {
                                        sub1_ok = true;
                                    } else {
                                        bad_cd = true;
                                    }
                                }
                            }
                        }
                    }
                    if sub1_ok && !bad_cd {
                        if let Some(top) = tops[cd_iv.0 as usize] {
                            let bound = Interval {
                                lo: min_after_dec,
                                hi: iv0,
                            }
                            .clamp(top);
                            clamps
                                .entry(cd_iv)
                                .and_modify(|cur| *cur = cur.join(bound))
                                .or_insert(bound);
                        }
                    }
                }
            }
        }
        let Some((iv, guard_op, lim_hi)) = guard else {
            continue;
        };
        let Some((iv0, _)) = find_init_before_loop(iv, hdr, body) else {
            continue;
        };
        let mut iv_step: Option<i128> = None;
        let mut iv_ok = true;
        for &bi in body {
            let b = &blocks[bi];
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
        header_info.insert(hdr, (iv, back_src, max_trips));
    }

    for (&hdr, &(iv, _back_src, max_trips)) in &header_info {
        let Some(body) = natural_loops.get(&hdr) else {
            continue;
        };

        // Compute product of enclosing loop trip counts (`None` if any enclosing loop has unknown trips).
        let mut enclosing_trips: Option<i128> = Some(max_trips);
        for (&ohdr, obody) in &natural_loops {
            if ohdr != hdr && obody.contains(&hdr) {
                if let Some(&(_, _, otrips)) = header_info.get(&ohdr) {
                    enclosing_trips = enclosing_trips.and_then(|cur| cur.checked_mul(otrips));
                } else {
                    enclosing_trips = None;
                    break;
                }
            }
        }

        // Identify blocks in `body` that belong to a strictly nested inner loop.
        let mut inner_blocks: HashSet<usize> = HashSet::new();
        for (&other_hdr, other_body) in &natural_loops {
            if other_hdr != hdr && body.contains(&other_hdr) {
                for &ob in other_body {
                    inner_blocks.insert(ob);
                }
            }
        }

        // Pre-scan bounded locals inside `body` (from Vec reads, callee return summaries, masks, remainders, shifts).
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
                    } else if let Some(Some(riv)) = ret_summaries.get(name) {
                        temp_iv.insert(*d, *riv);
                    } else if let Some(&lf) = leaf_fns.get(name) {
                        let empty_r = HashMap::new();
                        let empty_v = HashMap::new();
                        let empty_c = HashSet::new();
                        if let Some(riv) = analyze_function_with(
                            lf, None, None, None, &empty_r, &empty_v, &empty_c, &empty_c, leaf_fns,
                            true, false,
                        )
                        .ret_iv
                        {
                            temp_iv.insert(*d, riv);
                        }
                    }
                }
            }
            for st in &blocks[bi].stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    match value {
                        MirRValue::IndexAccess {
                            base: MirValue::Local(vid),
                            ..
                        } => {
                            let root = resolve_vec_root(*vid, vec_aliases);
                            if let Some(Some(eiv)) = vec_elems.get(&root) {
                                temp_iv.insert(*dest, *eiv);
                            }
                        }
                        MirRValue::Use(MirValue::Local(src)) => {
                            if let Some(&iv_s) = temp_iv.get(src) {
                                temp_iv.insert(*dest, iv_s);
                            } else if let Some(&iv_c) = clamps.get(src) {
                                temp_iv.insert(*dest, iv_c);
                            }
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::BitAnd,
                            left,
                            right,
                        } => {
                            let mask = match (left, right) {
                                (_, MirValue::Const(MirConst::Int(m, _))) if *m >= 0 => Some(*m),
                                (MirValue::Const(MirConst::Int(m, _)), _) if *m >= 0 => Some(*m),
                                _ => None,
                            };
                            if let Some(m) = mask {
                                temp_iv.insert(*dest, Interval { lo: 0, hi: m });
                            }
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::Rem,
                            right: MirValue::Const(MirConst::Int(m, _)),
                            ..
                        } if *m >= 1 => {
                            temp_iv.insert(
                                *dest,
                                Interval {
                                    lo: -(m - 1),
                                    hi: m - 1,
                                },
                            );
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::Shr,
                            left: MirValue::Local(l),
                            right: MirValue::Const(MirConst::Int(sh, _)),
                        } if (0..63).contains(sh) => {
                            if let Some(liv) =
                                temp_iv.get(l).copied().or_else(|| clamps.get(l).copied())
                            {
                                let s = *sh as u32;
                                temp_iv.insert(
                                    *dest,
                                    Interval {
                                        lo: liv.lo >> s,
                                        hi: liv.hi >> s,
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        // For each non-escaped integer local `acc != iv`, inspect all writes to `acc` in `body`,
        // including contractive leaky-integrator recurrences `s = s - (s >> k) + d`.
        #[derive(Clone, Copy)]
        enum AccWrite {
            Delta(Interval),
            Contractive { shift: u32, delta: Interval },
            Unknown,
        }

        let mut writes_in_body: HashMap<LocalId, Vec<(usize, AccWrite)>> = HashMap::new();
        for &bi in body {
            let mut acc_delta_tmp: HashMap<LocalId, (LocalId, Interval)> = HashMap::new();
            let mut shr_self_tmp: HashMap<LocalId, (LocalId, u32)> = HashMap::new();
            let mut decay_tmp: HashMap<LocalId, (LocalId, u32)> = HashMap::new();
            let mut contract_tmp: HashMap<LocalId, (LocalId, u32, Interval)> = HashMap::new();
            for st in &blocks[bi].stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if let MirRValue::BinaryOp {
                        op: BinOp::Shr,
                        left: MirValue::Local(l),
                        right: MirValue::Const(MirConst::Int(k, _)),
                    } = value
                    {
                        if (1..=30).contains(k) {
                            shr_self_tmp.insert(*dest, (*l, *k as u32));
                        }
                    }
                    if let MirRValue::BinaryOp {
                        op: BinOp::Sub,
                        left: MirValue::Local(l),
                        right: MirValue::Local(r),
                    } = value
                    {
                        if let Some(&(base, k)) = shr_self_tmp.get(r) {
                            if base == *l {
                                decay_tmp.insert(*dest, (base, k));
                            }
                        }
                    }
                    // Check `tmp = acc +/- d` or `tmp = decay_tmp +/- d`.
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
                            MirValue::Local(rid) => temp_iv
                                .get(rid)
                                .copied()
                                .or_else(|| clamps.get(rid).copied())
                                .or_else(|| {
                                    prev_block_in
                                        .and_then(|p_in| p_in.get(bi))
                                        .and_then(|s_opt| s_opt.as_ref())
                                        .and_then(|st_in| {
                                            st_in.vars.get(rid.0 as usize).copied().flatten()
                                        })
                                        .filter(|iv_p| {
                                            tops.get(rid.0 as usize)
                                                .copied()
                                                .flatten()
                                                .is_some_and(|t| iv_p.lo > t.lo || iv_p.hi < t.hi)
                                        })
                                }),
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
                            if let Some(&(base, k)) = decay_tmp.get(l) {
                                contract_tmp.insert(*dest, (base, k, signed_delta));
                            } else {
                                acc_delta_tmp.insert(*dest, (*l, signed_delta));
                            }
                        }
                    }
                    if *dest != iv && !escaped.contains(dest) && tops[dest.0 as usize].is_some() {
                        let w_kind = if inner_blocks.contains(&bi) {
                            AccWrite::Unknown
                        } else {
                            match value {
                                MirRValue::Use(MirValue::Local(t)) => {
                                    if let Some(&(base, k, d)) = contract_tmp.get(t) {
                                        if base == *dest {
                                            AccWrite::Contractive { shift: k, delta: d }
                                        } else {
                                            AccWrite::Unknown
                                        }
                                    } else if let Some(&(base, d)) = acc_delta_tmp.get(t) {
                                        if base == *dest {
                                            AccWrite::Delta(d)
                                        } else {
                                            AccWrite::Unknown
                                        }
                                    } else {
                                        AccWrite::Unknown
                                    }
                                }
                                MirRValue::BinaryOp {
                                    op: op @ (BinOp::Add | BinOp::Sub),
                                    left: MirValue::Local(l),
                                    right,
                                } => {
                                    let d_iv = match right {
                                        MirValue::Const(MirConst::Int(c, _)) => {
                                            Some(Interval::const_val(*c))
                                        }
                                        MirValue::Const(MirConst::Uint(c, _)) => {
                                            i128::try_from(*c).ok().map(Interval::const_val)
                                        }
                                        MirValue::Local(rid) => temp_iv
                                            .get(rid)
                                            .copied()
                                            .or_else(|| clamps.get(rid).copied())
                                            .or_else(|| {
                                                prev_block_in
                                                    .and_then(|p_in| p_in.get(bi))
                                                    .and_then(|s_opt| s_opt.as_ref())
                                                    .and_then(|st_in| {
                                                        st_in
                                                            .vars
                                                            .get(rid.0 as usize)
                                                            .copied()
                                                            .flatten()
                                                    })
                                                    .filter(|iv_p| {
                                                        tops.get(rid.0 as usize)
                                                            .copied()
                                                            .flatten()
                                                            .is_some_and(|t| {
                                                                iv_p.lo > t.lo || iv_p.hi < t.hi
                                                            })
                                                    })
                                            }),
                                        _ => None,
                                    };
                                    if let Some(div) = d_iv {
                                        let sd = if matches!(op, BinOp::Add) {
                                            div
                                        } else {
                                            Interval {
                                                lo: -div.hi,
                                                hi: -div.lo,
                                            }
                                        };
                                        if l == dest {
                                            AccWrite::Delta(sd)
                                        } else if let Some(&(base, k)) = decay_tmp.get(l) {
                                            if base == *dest {
                                                AccWrite::Contractive {
                                                    shift: k,
                                                    delta: sd,
                                                }
                                            } else {
                                                AccWrite::Unknown
                                            }
                                        } else {
                                            AccWrite::Unknown
                                        }
                                    } else {
                                        AccWrite::Unknown
                                    }
                                }
                                _ => AccWrite::Unknown,
                            }
                        };
                        writes_in_body.entry(*dest).or_default().push((bi, w_kind));
                    }
                }
            }
            if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
                if *d != iv && tops[d.0 as usize].is_some() {
                    writes_in_body
                        .entry(*d)
                        .or_default()
                        .push((bi, AccWrite::Unknown));
                }
            }
        }

        for (acc, writes) in writes_in_body {
            if writes.iter().any(|(_, w)| matches!(w, AccWrite::Unknown)) {
                continue;
            }
            let Some((c0, direct_reset)) = find_init_before_loop(acc, hdr, body) else {
                continue;
            };
            let Some(top) = tops[acc.0 as usize] else {
                continue;
            };
            // Case A: Single contractive recurrence `s = s - (s >> k) + d` (`|s| <= max(|c0|, (M + 1) << k)`).
            if writes.len() == 1 {
                if let AccWrite::Contractive { shift, delta } = writes[0].1 {
                    let mag = delta.lo.unsigned_abs().max(delta.hi.unsigned_abs());
                    if let Ok(mag_i) = i128::try_from(mag) {
                        if let Some(fp_bound) =
                            mag_i.checked_add(1).and_then(|m1| m1.checked_shl(shift))
                        {
                            let rad = fp_bound.max(c0.abs());
                            let bound = Interval { lo: -rad, hi: rad }.clamp(top);
                            clamps
                                .entry(acc)
                                .and_modify(|cur| *cur = cur.join(bound))
                                .or_insert(bound);
                            continue;
                        }
                    }
                }
            }
            if writes.iter().any(|(_, w)| !matches!(w, AccWrite::Delta(_))) {
                continue;
            }
            let Some(eff_trips) = (if direct_reset {
                Some(max_trips)
            } else {
                enclosing_trips
            }) else {
                continue;
            };
            let mut neg_per_iter: i128 = 0;
            let mut pos_per_iter: i128 = 0;
            let mut overflowed = false;
            for (_, w) in &writes {
                let AccWrite::Delta(d) = w else {
                    unreachable!();
                };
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
                neg_per_iter.checked_mul(eff_trips),
                pos_per_iter.checked_mul(eff_trips),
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

    // 4. Closed mutual-copy / constant / bitmask SCC clamp (e.g. FSM `state` <-> `next_state` in `[0, 7]`).
    {
        let mut seed_iv: HashMap<LocalId, Option<Interval>> = HashMap::new();
        let mut copy_deps: HashMap<LocalId, Vec<LocalId>> = HashMap::new();
        let mut poisoned_scc: HashSet<LocalId> = escaped.clone();
        for (li, local) in func.locals.iter().enumerate() {
            if local.is_param {
                let lid = LocalId(li as u32);
                if let Some(piv) = entry_vars.get(li).copied().flatten() {
                    if tops.get(li).copied().flatten() != Some(piv) {
                        seed_iv.insert(lid, Some(piv));
                    } else {
                        poisoned_scc.insert(lid);
                    }
                } else {
                    poisoned_scc.insert(lid);
                }
            }
        }
        for b in blocks {
            for st in &b.stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if tops.get(dest.0 as usize).copied().flatten().is_none() {
                        continue;
                    }
                    if poisoned_scc.contains(dest) {
                        continue;
                    }
                    match value {
                        MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => {
                            let iv = Interval { lo: *c, hi: *c };
                            let slot = seed_iv.entry(*dest).or_insert(None);
                            *slot = Some(slot.map_or(iv, |cur| cur.join(iv)));
                        }
                        MirRValue::Use(MirValue::Local(src)) => {
                            if src != dest {
                                copy_deps.entry(*dest).or_default().push(*src);
                            }
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::BitAnd,
                            left,
                            right,
                        } => {
                            let mask_c = match (left, right) {
                                (_, MirValue::Const(MirConst::Int(m, _))) if *m >= 0 => Some(*m),
                                (MirValue::Const(MirConst::Int(m, _)), _) if *m >= 0 => Some(*m),
                                _ => None,
                            };
                            if let Some(m) = mask_c {
                                let iv = Interval { lo: 0, hi: m };
                                let slot = seed_iv.entry(*dest).or_insert(None);
                                *slot = Some(slot.map_or(iv, |cur| cur.join(iv)));
                            } else {
                                poisoned_scc.insert(*dest);
                            }
                        }
                        _ => {
                            poisoned_scc.insert(*dest);
                        }
                    }
                }
            }
            if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
                poisoned_scc.insert(*d);
            }
        }
        // Propagate poisoning across `copy_deps`, then join intervals to fixed point.
        loop {
            let mut grew = false;
            for (&d, srcs) in &copy_deps {
                if !poisoned_scc.contains(&d) && srcs.iter().any(|s| poisoned_scc.contains(s)) {
                    poisoned_scc.insert(d);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let mut scc_bounds: HashMap<LocalId, Interval> = seed_iv
            .into_iter()
            .filter_map(|(k, v)| {
                if poisoned_scc.contains(&k) {
                    None
                } else {
                    v.map(|iv| (k, iv))
                }
            })
            .collect();
        for _iter in 0..8 {
            let mut changed = false;
            for (&d, srcs) in &copy_deps {
                if poisoned_scc.contains(&d) {
                    continue;
                }
                if srcs.iter().all(|s| scc_bounds.contains_key(s)) {
                    let mut joined = scc_bounds.get(&d).copied();
                    for s in srcs {
                        let siv = scc_bounds[s];
                        joined = Some(joined.map_or(siv, |cur| cur.join(siv)));
                    }
                    if let Some(jiv) = joined {
                        if scc_bounds.get(&d) != Some(&jiv) {
                            scc_bounds.insert(d, jiv);
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for (lid, iv) in scc_bounds {
            if let Some(top) = tops.get(lid.0 as usize).copied().flatten() {
                let bound = iv.clamp(top);
                clamps
                    .entry(lid)
                    .and_modify(|cur| *cur = cur.intersect(bound).unwrap_or(*cur))
                    .or_insert(bound);
            }
        }
    }

    // 5. Heron Newton-Raphson `g = (g + n / g) >> 1` (or `/ 2`) convexity bound:
    // If `g_0 in [1, M]` (`M <= i64::MAX / 4`) and loop-invariant `n in [0, N]` (`N <= i64::MAX / 4`),
    // then on every iteration `1 <= g <= max(M, (1 + N) / 2)`.
    if let Some(prev_in) = prev_block_in {
        let mut hdr_backs: HashMap<usize, Vec<usize>> = HashMap::new();
        for &(src, hdr) in backedges {
            hdr_backs.entry(hdr).or_default().push(src);
        }
        for (&hdr, srcs) in &hdr_backs {
            if srcs.len() != 1 {
                continue;
            }
            let mut body: HashSet<usize> = HashSet::new();
            body.insert(hdr);
            body.insert(srcs[0]);
            let mut stack = vec![srcs[0]];
            while let Some(u) = stack.pop() {
                for &p in &preds[u] {
                    if body.insert(p) {
                        stack.push(p);
                    }
                }
            }
            let mut written_in_body: HashMap<LocalId, usize> = HashMap::new();
            let mut bad_loop = false;
            for &bi in &body {
                for st in &blocks[bi].stmts {
                    if let MirStmtKind::Assign { dest, .. } = &st.kind {
                        *written_in_body.entry(*dest).or_insert(0) += 1;
                    }
                }
                if let Some(MirTerminator::Call { dest: Some(d), .. }) = &blocks[bi].terminator {
                    *written_in_body.entry(*d).or_insert(0) += 1;
                }
                if matches!(blocks[bi].terminator, Some(MirTerminator::Call { .. })) {
                    bad_loop = true;
                }
            }
            if bad_loop {
                continue;
            }
            // Compute pre-header interval for `(g, n)` from non-body predecessors of `hdr`.
            let pre_iv = |lid: LocalId| -> Option<Interval> {
                let mut acc: Option<Interval> = None;
                for &p in &preds[hdr] {
                    if body.contains(&p) {
                        continue;
                    }
                    let st = prev_in.get(p)?.as_ref()?;
                    let mut iv = st.vars.get(lid.0 as usize)?.as_ref().copied()?;
                    // Also walk assignments in `blocks[p]` so `g` initialized in preheader `p` is seen!
                    for stmt in &blocks[p].stmts {
                        if let MirStmtKind::Assign { dest, value } = &stmt.kind {
                            if *dest == lid {
                                iv = match value {
                                    MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => {
                                        Interval { lo: *c, hi: *c }
                                    }
                                    MirRValue::Use(MirValue::Local(s)) => {
                                        st.vars.get(s.0 as usize).copied().flatten()?
                                    }
                                    _ => return None,
                                };
                            }
                        }
                    }
                    acc = Some(acc.map_or(iv, |c| c.join(iv)));
                }
                acc
            };
            for &bi in &body {
                let mut div_map: HashMap<LocalId, (LocalId, LocalId)> = HashMap::new();
                let mut sum_map: HashMap<LocalId, (LocalId, LocalId)> = HashMap::new();
                let mut half_map: HashMap<LocalId, (LocalId, LocalId)> = HashMap::new();
                for st in &blocks[bi].stmts {
                    if let MirStmtKind::Assign { dest, value } = &st.kind {
                        match value {
                            MirRValue::BinaryOp {
                                op: BinOp::Div,
                                left: MirValue::Local(num),
                                right: MirValue::Local(den),
                            } if !written_in_body.contains_key(num) => {
                                div_map.insert(*dest, (*num, *den));
                            }
                            MirRValue::BinaryOp {
                                op: BinOp::Add,
                                left: MirValue::Local(a),
                                right: MirValue::Local(b),
                            } => {
                                if let Some(&(num, den)) = div_map.get(b) {
                                    if *a == den {
                                        sum_map.insert(*dest, (num, den));
                                    }
                                } else if let Some(&(num, den)) = div_map.get(a) {
                                    if *b == den {
                                        sum_map.insert(*dest, (num, den));
                                    }
                                }
                            }
                            MirRValue::BinaryOp {
                                op: BinOp::Shr,
                                left: MirValue::Local(s),
                                right: MirValue::Const(MirConst::Int(1, _)),
                            }
                            | MirRValue::BinaryOp {
                                op: BinOp::Div,
                                left: MirValue::Local(s),
                                right: MirValue::Const(MirConst::Int(2, _)),
                            } => {
                                if let Some(&pair) = sum_map.get(s) {
                                    half_map.insert(*dest, pair);
                                }
                            }
                            MirRValue::Use(MirValue::Local(h)) => {
                                if let Some(&(num, g_id)) = half_map.get(h) {
                                    if *dest == g_id
                                        && !escaped.contains(&g_id)
                                        && written_in_body.get(&g_id) == Some(&1)
                                    {
                                        let cap_lim = (i64::MAX as i128) / 4;
                                        if let (Some(g0), Some(niv)) = (pre_iv(g_id), pre_iv(num)) {
                                            if g0.lo >= 1
                                                && g0.hi <= cap_lim
                                                && niv.lo >= 0
                                                && niv.hi <= cap_lim
                                            {
                                                let g_hi = g0.hi.max((1 + niv.hi) / 2);
                                                let bound = Interval { lo: 1, hi: g_hi };
                                                clamps.insert(g_id, bound);
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        // 6. Monotone non-negative counter across nested counted loops (`acc = c0` outside loops,
        //    only updated via `acc = acc + step` with `0 <= step <= S` inside counted loops):
        //    `c0 <= acc <= c0 + sum(prod_trips * S)` when bounded within `i64::MAX / 4`.
        {
            let mut loop_bodies_c: HashMap<usize, (HashSet<usize>, i128)> = HashMap::new();
            for (&hdr, srcs) in &hdr_backs {
                if srcs.len() != 1 {
                    continue;
                }
                let back_src = srcs[0];
                let mut body: HashSet<usize> = HashSet::new();
                body.insert(hdr);
                body.insert(back_src);
                let mut st_q = vec![back_src];
                while let Some(u) = st_q.pop() {
                    for &p in &preds[u] {
                        if body.insert(p) {
                            st_q.push(p);
                        }
                    }
                }
                let Some(MirTerminator::If {
                    cond: MirValue::Local(cid),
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
                    .is_some_and(|ei| body.contains(ei));
                if !(then_in && !else_in) {
                    continue;
                }
                let mut g_trips: Option<(LocalId, i128)> = None;
                for st in &blocks[hdr].stmts {
                    if let MirStmtKind::Assign {
                        dest,
                        value:
                            MirRValue::BinaryOp {
                                op: gop @ (BinOp::Lt | BinOp::Le),
                                left: MirValue::Local(iv),
                                right,
                            },
                    } = &st.kind
                    {
                        if dest == cid {
                            let lim = match right {
                                MirValue::Const(MirConst::Int(c, _)) => Some(*c),
                                MirValue::Local(rid) => prev_in
                                    .get(hdr)
                                    .and_then(|o| o.as_ref())
                                    .and_then(|s| s.vars.get(rid.0 as usize).copied().flatten())
                                    .filter(|iv_r| iv_r.hi < (i64::MAX as i128) / 4)
                                    .map(|iv_r| iv_r.hi),
                                _ => None,
                            };
                            if let Some(l_hi) = lim {
                                let t = if matches!(gop, BinOp::Lt) {
                                    l_hi
                                } else {
                                    l_hi.saturating_add(1)
                                };
                                if t >= 0 {
                                    g_trips = Some((*iv, t));
                                }
                            }
                        }
                    }
                }
                let Some((iv, trips)) = g_trips else {
                    continue;
                };
                // Verify `iv` starts `>= 0` before `hdr` and increments by `>= 1` at `back_src` (or via `+ step` with `step >= 1`).
                let pre_nn = preds[hdr].iter().filter(|p| !body.contains(p)).all(|&p| {
                    blocks[p].stmts.iter().rev().find_map(|st| match &st.kind {
                        MirStmtKind::Assign { dest, value } if *dest == iv => Some(match value {
                            MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => *c >= 0,
                            MirRValue::Use(MirValue::Local(s)) => prev_in
                                .get(p)
                                .and_then(|o| o.as_ref())
                                .and_then(|st_p| st_p.vars.get(s.0 as usize).copied().flatten())
                                .is_some_and(|iv_s| iv_s.lo >= 0),
                            _ => false,
                        }),
                        _ => None,
                    }) == Some(true)
                });
                if !pre_nn {
                    continue;
                }
                let mut iv_ok = false;
                let mut iv_bad = false;
                for &bi in &body {
                    let mut pos_add: HashSet<LocalId> = HashSet::new();
                    for st in &blocks[bi].stmts {
                        if let MirStmtKind::Assign { dest, value } = &st.kind {
                            if let MirRValue::BinaryOp {
                                op: BinOp::Add,
                                left: MirValue::Local(l),
                                right,
                            } = value
                            {
                                if *l == iv {
                                    let r_pos = match right {
                                        MirValue::Const(MirConst::Int(c, _)) => *c >= 1,
                                        MirValue::Local(rid) => prev_in
                                            .get(bi)
                                            .and_then(|o| o.as_ref())
                                            .and_then(|s| {
                                                s.vars.get(rid.0 as usize).copied().flatten()
                                            })
                                            .is_some_and(|iv_r| iv_r.lo >= 1),
                                        _ => false,
                                    };
                                    if r_pos {
                                        pos_add.insert(*dest);
                                    }
                                }
                            }
                            if *dest == iv {
                                if matches!(value, MirRValue::Use(MirValue::Local(t)) if pos_add.contains(t))
                                    || pos_add.contains(dest)
                                {
                                    iv_ok = true;
                                } else {
                                    iv_bad = true;
                                }
                            }
                        }
                    }
                }
                if iv_ok && !iv_bad {
                    loop_bodies_c.insert(hdr, (body, trips));
                }
            }

            let all_loop_blks: HashSet<usize> = loop_bodies_c
                .values()
                .flat_map(|(b, _)| b.iter().copied())
                .collect();
            // Check any non-escaped i64 local initialized once outside all loops to `c0 >= 0`
            // and otherwise ONLY incremented by bounded `0 <= step <= S` inside `loop_bodies_c`.
            for (li, loc) in func.locals.iter().enumerate() {
                let lid = LocalId(li as u32);
                if loc.is_param
                    || escaped.contains(&lid)
                    || clamps.contains_key(&lid)
                    || !matches!(loc.ty, MirType::Int(IntSize::I64, true))
                {
                    continue;
                }
                let mut init_c0: Option<i128> = None;
                let mut init_cnt = 0usize;
                let mut inc_sites: Vec<(usize, i128)> = Vec::new();
                let mut poisoned_acc = false;

                for (bi, b) in blocks.iter().enumerate() {
                    let mut add_step_tmp: HashMap<LocalId, i128> = HashMap::new();
                    for st in &b.stmts {
                        if let MirStmtKind::Assign { dest, value } = &st.kind {
                            if let MirRValue::BinaryOp {
                                op: BinOp::Add,
                                left: MirValue::Local(l),
                                right,
                            } = value
                            {
                                if *l == lid {
                                    let step_hi = match right {
                                        MirValue::Const(MirConst::Int(c, _)) if *c >= 0 => Some(*c),
                                        MirValue::Local(rid) => prev_in
                                            .get(bi)
                                            .and_then(|o| o.as_ref())
                                            .and_then(|s| {
                                                s.vars.get(rid.0 as usize).copied().flatten()
                                            })
                                            .filter(|iv_r| {
                                                iv_r.lo >= 0 && iv_r.hi <= (i32::MAX as i128)
                                            })
                                            .map(|iv_r| iv_r.hi),
                                        _ => None,
                                    };
                                    if let Some(sh) = step_hi {
                                        add_step_tmp.insert(*dest, sh);
                                    }
                                }
                            }
                            if *dest == lid {
                                if !all_loop_blks.contains(&bi)
                                    && !hdr_backs.values().any(|v| v.contains(&bi))
                                {
                                    if let MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) =
                                        value
                                    {
                                        if *c >= 0 && init_cnt == 0 {
                                            init_c0 = Some(*c);
                                            init_cnt = 1;
                                            continue;
                                        }
                                    }
                                    poisoned_acc = true;
                                } else if let MirRValue::Use(MirValue::Local(t)) = value {
                                    if let Some(&sh) = add_step_tmp.get(t) {
                                        inc_sites.push((bi, sh));
                                    } else {
                                        poisoned_acc = true;
                                    }
                                } else if let Some(&sh) = add_step_tmp.get(dest) {
                                    inc_sites.push((bi, sh));
                                } else {
                                    poisoned_acc = true;
                                }
                            }
                        }
                    }
                    if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
                        if *d == lid {
                            poisoned_acc = true;
                        }
                    }
                }
                let Some(c0) = init_c0 else {
                    continue;
                };
                if poisoned_acc || inc_sites.is_empty() {
                    continue;
                }
                // Ensure every loop containing any `inc_site` is in `loop_bodies_c`.
                let mut total_gain: i128 = 0;
                let mut all_loops_known = true;
                for &(bi, sh) in &inc_sites {
                    // Reject if `bi` lies in ANY natural loop not in `loop_bodies_c`.
                    for (&hdr, srcs) in &hdr_backs {
                        if loop_bodies_c.contains_key(&hdr) {
                            continue;
                        }
                        let mut bset = HashSet::new();
                        bset.insert(hdr);
                        let mut q = srcs.clone();
                        for &s in &q {
                            bset.insert(s);
                        }
                        while let Some(u) = q.pop() {
                            for &p in &preds[u] {
                                if bset.insert(p) {
                                    q.push(p);
                                }
                            }
                        }
                        if bset.contains(&bi) {
                            all_loops_known = false;
                            break;
                        }
                    }
                    if !all_loops_known {
                        break;
                    }
                    let mut prod: i128 = 1;
                    for (body, mt) in loop_bodies_c.values() {
                        if body.contains(&bi) {
                            if let Some(p) = prod.checked_mul(*mt) {
                                prod = p;
                            } else {
                                all_loops_known = false;
                                break;
                            }
                        }
                    }
                    if !all_loops_known {
                        break;
                    }
                    if let Some(site_max) = prod.checked_mul(sh) {
                        if let Some(ns) = total_gain.checked_add(site_max) {
                            total_gain = ns;
                        } else {
                            all_loops_known = false;
                            break;
                        }
                    } else {
                        all_loops_known = false;
                        break;
                    }
                }
                let cap_lim = (i64::MAX as i128) / 4;
                if all_loops_known {
                    if let Some(hi) = c0.checked_add(total_gain) {
                        if hi <= cap_lim {
                            clamps.insert(lid, Interval { lo: c0, hi });
                        }
                    }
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
    entry_vars: &[Option<Interval>],
    vec_aliases: &HashMap<LocalId, LocalId>,
    vec_len_in: Option<&[Option<usize>]>,
    non_resizing_fns: &HashSet<String>,
) -> Vec<HashMap<LocalId, usize>> {
    let n = blocks.len();
    let mut per_block: Vec<HashMap<LocalId, usize>> = vec![HashMap::new(); n];
    if n == 0 {
        return per_block;
    }

    // Determine which Vec root locals might be shrunk or reassigned.
    let mut may_shrink: HashSet<LocalId> = HashSet::new();
    let mut new_vec_defs: HashSet<LocalId> = HashSet::new();
    let mut vec_assign_counts: HashMap<LocalId, usize> = HashMap::new();
    for b in blocks {
        if let Some(MirTerminator::Call {
            func: callee,
            dest: Some(d),
            ..
        }) = &b.terminator
        {
            if callee_fn_name(callee)
                .is_some_and(|nm| nm == "Vec_new" || nm.starts_with("build_hvec_new_"))
            {
                new_vec_defs.insert(*d);
            } else if func
                .locals
                .get(d.0 as usize)
                .is_some_and(|l| is_vec_or_vec_ptr(&l.ty))
            {
                may_shrink.insert(resolve_vec_root(*d, vec_aliases));
            }
        }
    }
    for b in blocks {
        for st in &b.stmts {
            match &st.kind {
                MirStmtKind::Assign { dest, .. } => {
                    if func
                        .locals
                        .get(dest.0 as usize)
                        .is_some_and(|l| matches!(l.ty, MirType::Vec(_)))
                    {
                        let root = resolve_vec_root(*dest, vec_aliases);
                        let cnt = vec_assign_counts.entry(*dest).or_insert(0);
                        *cnt += 1;
                        if !vec_aliases.contains_key(dest) && !new_vec_defs.contains(dest) {
                            may_shrink.insert(*dest);
                            may_shrink.insert(root);
                        } else if *cnt > 1 && *dest == root {
                            may_shrink.insert(root);
                        }
                    }
                }
                MirStmtKind::DerefAssign { ptr, .. } => {
                    if func
                        .locals
                        .get(ptr.0 as usize)
                        .is_some_and(|l| is_vec_or_vec_ptr(&l.ty))
                    {
                        may_shrink.insert(resolve_vec_root(*ptr, vec_aliases));
                    }
                }
                _ => {}
            }
        }
        if let Some(MirTerminator::Call {
            func: callee, args, ..
        }) = &b.terminator
        {
            let cname = callee_fn_name(callee);
            let safe_call = cname.is_some_and(|name| {
                name == "Vec_new"
                    || name.starts_with("build_hvec_new_")
                    || name.starts_with("build_hvec_push_")
                    || name.starts_with("build_hvec_get_")
                    || name.starts_with("build_hvec_set_")
                    || name == "build_hvec_len"
                    || non_resizing_fns.contains(name)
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
                if is_vec_or_vec_ptr(&local.ty) && !may_shrink.contains(&id) {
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

    // Constant single-assign lookup (with arithmetic propagation) for loop limits like `n * n` or `rows * words * 8`.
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
    for _pass in 0..4 {
        let eval_v = |v: &MirValue, map: &HashMap<LocalId, Option<i128>>| -> Option<i128> {
            match v {
                MirValue::Const(MirConst::Int(c, _)) => Some(*c),
                MirValue::Const(MirConst::Uint(c, _)) => i128::try_from(*c).ok(),
                MirValue::Local(id) => map.get(id).copied().flatten(),
                _ => None,
            }
        };
        for (&dest, rhs_opt) in &single_rhs {
            if single_const.get(&dest).copied().flatten().is_some() {
                continue;
            }
            let Some(rhs) = rhs_opt else {
                single_const.insert(dest, None);
                continue;
            };
            let cval = match rhs {
                MirRValue::Use(v) => eval_v(v, &single_const),
                MirRValue::BinaryOp { op, left, right } => {
                    if let (Some(lv), Some(rv)) =
                        (eval_v(left, &single_const), eval_v(right, &single_const))
                    {
                        match op {
                            BinOp::Add => lv.checked_add(rv),
                            BinOp::Sub => lv.checked_sub(rv),
                            BinOp::Mul => lv.checked_mul(rv),
                            BinOp::Shl if (0..63).contains(&rv) => lv.checked_shl(rv as u32),
                            _ => None,
                        }
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if cval.is_some() {
                single_const.insert(dest, cval);
            }
        }
    }

    // Group backedges by header and identify counted `for iv in 0..N` loops.
    let mut header_backs: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(src, hdr) in backedges {
        header_backs.entry(hdr).or_default().push(src);
    }

    struct CountedLoop {
        hdr: usize,
        back_src: usize,
        then_idx: usize,
        else_idx: usize,
        n_trips: usize,
        body: HashSet<usize>,
    }

    let mut counted_loops: HashMap<usize, CountedLoop> = HashMap::new();
    for (&hdr, srcs) in &header_backs {
        if srcs.len() != 1 {
            continue;
        }
        let back_src = srcs[0];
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
                            .or_else(|| {
                                func.locals
                                    .get(rid.0 as usize)
                                    .filter(|l| l.is_param)
                                    .and_then(|_| entry_vars.get(rid.0 as usize).copied().flatten())
                                    .map(|iv| iv.lo)
                            })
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
        if iv_step_ok && !iv_other_write {
            counted_loops.insert(
                hdr,
                CountedLoop {
                    hdr,
                    back_src,
                    then_idx,
                    else_idx,
                    n_trips,
                    body,
                },
            );
        }
    }

    let apply_min_len_after_exit =
        |else_idx: usize, root: LocalId, min_len: usize, out: &mut [HashMap<LocalId, usize>]| {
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
            for (bi, m) in out.iter_mut().enumerate() {
                if !reach_without_exit.contains(&bi) {
                    m.entry(root)
                        .and_modify(|cur| *cur = (*cur).max(min_len))
                        .or_insert(min_len);
                }
            }
        };

    for cl in counted_loops.values() {
        // Group all push blocks in `cl.body` by their Vec root (supports multi-branch `if/else` pushes).
        let mut push_blocks_by_root: HashMap<LocalId, HashSet<usize>> = HashMap::new();
        for &bi in &cl.body {
            if let Some(MirTerminator::Call {
                func: callee, args, ..
            }) = &blocks[bi].terminator
            {
                if callee_fn_name(callee).is_some_and(|nm| nm.starts_with("build_hvec_push_")) {
                    if let Some(MirValue::Local(vid)) = args.first() {
                        let root = resolve_vec_root(*vid, vec_aliases);
                        if !may_shrink.contains(&root) {
                            push_blocks_by_root.entry(root).or_default().insert(bi);
                        }
                    }
                }
            }
        }

        for (root, pset) in push_blocks_by_root {
            // Check whether `pset` cuts every path from `cl.then_idx` to `cl.back_src` inside `cl.body`.
            let mut seen: HashSet<usize> = HashSet::new();
            let mut q: VecDeque<usize> = VecDeque::new();
            if !pset.contains(&cl.then_idx) {
                seen.insert(cl.then_idx);
                q.push_back(cl.then_idx);
            }
            while let Some(u) = q.pop_front() {
                if u == cl.back_src {
                    break;
                }
                for &v in &succs[u] {
                    if !pset.contains(&v) && v != cl.hdr && cl.body.contains(&v) && seen.insert(v) {
                        q.push_back(v);
                    }
                }
            }
            if seen.contains(&cl.back_src) {
                continue;
            }

            apply_min_len_after_exit(cl.else_idx, root, cl.n_trips, &mut per_block);

            // Check if `cl` is nested inside an outer `CountedLoop` `outer_cl` such that `cl.hdr`
            // cuts every path from `outer_cl.then_idx` to `outer_cl.back_src` inside `outer_cl.body`.
            for outer_cl in counted_loops.values() {
                if outer_cl.hdr == cl.hdr
                    || !outer_cl.body.contains(&cl.hdr)
                    || cl.body.contains(&outer_cl.hdr)
                {
                    continue;
                }
                let mut o_seen: HashSet<usize> = HashSet::new();
                let mut o_q: VecDeque<usize> = VecDeque::new();
                if outer_cl.then_idx != cl.hdr {
                    o_seen.insert(outer_cl.then_idx);
                    o_q.push_back(outer_cl.then_idx);
                }
                while let Some(u) = o_q.pop_front() {
                    if u == outer_cl.back_src {
                        break;
                    }
                    for &v in &succs[u] {
                        if v != cl.hdr
                            && v != outer_cl.hdr
                            && outer_cl.body.contains(&v)
                            && o_seen.insert(v)
                        {
                            o_q.push_back(v);
                        }
                    }
                }
                if !o_seen.contains(&outer_cl.back_src) {
                    if let Some(prod) = outer_cl.n_trips.checked_mul(cl.n_trips) {
                        apply_min_len_after_exit(outer_cl.else_idx, root, prod, &mut per_block);
                    }
                }
            }
        }
    }

    // Sound straight-line dominating push counting (e.g. `b.push(b0); ... b.push(b4);` in nbody).
    // Compute blocks belonging to any natural loop so we only count acyclic dominating pushes
    // on non-shrinking Vecs whose allocation itself is outside all loops.
    let mut in_any_loop: HashSet<usize> = HashSet::new();
    for (&hdr, srcs) in &header_backs {
        in_any_loop.insert(hdr);
        let mut st = Vec::new();
        for &s in srcs {
            if in_any_loop.insert(s) {
                st.push(s);
            }
        }
        while let Some(u) = st.pop() {
            for &p in &preds[u] {
                if p != hdr && in_any_loop.insert(p) {
                    st.push(p);
                }
            }
        }
    }
    let mut loop_defined_roots: HashSet<LocalId> = HashSet::new();
    for (bi, b) in blocks.iter().enumerate() {
        if !in_any_loop.contains(&bi) {
            continue;
        }
        if let Some(MirTerminator::Call {
            func: callee,
            dest: Some(d),
            ..
        }) = &b.terminator
        {
            if callee_fn_name(callee)
                .is_some_and(|nm| nm == "Vec_new" || nm.starts_with("build_hvec_new_"))
            {
                loop_defined_roots.insert(resolve_vec_root(*d, vec_aliases));
            }
        }
    }
    let mut straight_pushes: Vec<(usize, LocalId)> = Vec::new();
    for (bi, b) in blocks.iter().enumerate() {
        if in_any_loop.contains(&bi) {
            continue;
        }
        if let Some(MirTerminator::Call {
            func: callee, args, ..
        }) = &b.terminator
        {
            if callee_fn_name(callee).is_some_and(|nm| nm.starts_with("build_hvec_push_")) {
                if let Some(MirValue::Local(vid)) = args.first() {
                    let root = resolve_vec_root(*vid, vec_aliases);
                    if !may_shrink.contains(&root) && !loop_defined_roots.contains(&root) {
                        straight_pushes.push((bi, root));
                    }
                }
            }
        }
    }
    if !straight_pushes.is_empty() {
        let mut dom: Vec<HashSet<usize>> = vec![(0..n).collect(); n];
        dom[0] = HashSet::from([0usize]);
        let mut changed = true;
        while changed {
            changed = false;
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
                    changed = true;
                }
            }
        }
        for (bi, m) in per_block.iter_mut().enumerate() {
            let mut counts: HashMap<LocalId, usize> = HashMap::new();
            for &(pb, root) in &straight_pushes {
                if pb != bi && dom[bi].contains(&pb) {
                    *counts.entry(root).or_insert(0) += 1;
                }
            }
            for (root, cnt) in counts {
                m.entry(root)
                    .and_modify(|cur| *cur = (*cur).max(cnt))
                    .or_insert(cnt);
            }
        }
    }

    per_block
}

/// Compute:
/// 1. `non_shrinking_vecs`: fresh local `build_hvec_new_*` Vec roots never shrunk or reassigned.
/// 2. `eq_len_pairs`: `v1 -> Vec<(v2, Option<mid_bi>)>` for lockstep-pushed local Vec pairs (`len(v1) == len(v2)`).
/// 3. `vec_max_lens`: sound upper bound on `len(v)` from enclosing upper-bounded loops.
#[allow(clippy::type_complexity)]
fn compute_monotonic_vec_relations(
    func: &MirFunction,
    blocks: &[MirBlock],
    block_index: &HashMap<u32, usize>,
    backedges: &HashSet<(usize, usize)>,
    entry_vars: &[Option<Interval>],
    vec_aliases: &HashMap<LocalId, LocalId>,
    non_resizing_fns: &HashSet<String>,
) -> (
    HashSet<LocalId>,
    HashMap<LocalId, Vec<(LocalId, Option<usize>)>>,
    HashMap<LocalId, i128>,
) {
    let n = blocks.len();
    let mut non_shrinking = HashSet::new();
    let mut eq_len_pairs: HashMap<LocalId, Vec<(LocalId, Option<usize>)>> = HashMap::new();
    let mut vec_max_lens: HashMap<LocalId, i128> = HashMap::new();
    if n == 0 {
        return (non_shrinking, eq_len_pairs, vec_max_lens);
    }

    // Identify fresh `build_hvec_new_*` destinations and direct single-def local Vec roots.
    let mut new_vec_defs: HashMap<LocalId, usize> = HashMap::new();
    for (bi, b) in blocks.iter().enumerate() {
        if let Some(MirTerminator::Call {
            func: callee,
            dest: Some(d),
            ..
        }) = &b.terminator
        {
            if callee_fn_name(callee)
                .is_some_and(|cn| cn == "Vec_new" || cn.starts_with("build_hvec_new_"))
            {
                new_vec_defs.insert(*d, bi);
            }
        }
    }

    let mut root_def_blk: HashMap<LocalId, usize> = HashMap::new();
    let mut poisoned: HashSet<LocalId> = HashSet::new();
    for (li, loc) in func.locals.iter().enumerate() {
        if loc.is_param || !matches!(loc.ty, MirType::Vec(_)) {
            continue;
        }
        let lid = LocalId(li as u32);
        let root = resolve_vec_root(lid, vec_aliases);
        if root != lid {
            continue;
        }
        if let Some(&db) = new_vec_defs.get(&lid) {
            root_def_blk.insert(lid, db);
        }
    }
    for (bi, b) in blocks.iter().enumerate() {
        for st in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                if func
                    .locals
                    .get(dest.0 as usize)
                    .is_some_and(|l| matches!(l.ty, MirType::Vec(_)))
                {
                    let root = resolve_vec_root(*dest, vec_aliases);
                    if root == *dest {
                        if let MirRValue::Use(MirValue::Local(src)) = value {
                            if let Some(&db) = new_vec_defs.get(src) {
                                if root_def_blk.insert(*dest, bi.max(db)).is_some() {
                                    poisoned.insert(*dest);
                                }
                                continue;
                            }
                        }
                        poisoned.insert(*dest);
                    }
                }
            }
        }
        if let Some(MirTerminator::Call {
            func: callee, args, ..
        }) = &b.terminator
        {
            let cname = callee_fn_name(callee);
            let safe_call = cname.is_some_and(|name| {
                name == "Vec_new"
                    || name.starts_with("build_hvec_new_")
                    || name.starts_with("build_hvec_push_")
                    || name.starts_with("build_hvec_get_")
                    || name.starts_with("build_hvec_set_")
                    || name == "build_hvec_len"
                    || non_resizing_fns.contains(name)
            });
            if !safe_call {
                for a in args {
                    if let MirValue::Local(vid) = a {
                        poisoned.insert(resolve_vec_root(*vid, vec_aliases));
                    }
                }
            }
        }
    }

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

    // Group backedges into natural loops `hdr -> body`.
    let mut loop_bodies: HashMap<usize, HashSet<usize>> = HashMap::new();
    let mut header_backs: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(src, hdr) in backedges {
        header_backs.entry(hdr).or_default().push(src);
    }
    for (&hdr, srcs) in &header_backs {
        let mut body: HashSet<usize> = HashSet::from([hdr]);
        let mut stack: Vec<usize> = Vec::new();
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
        loop_bodies.insert(hdr, body);
    }

    for (&root, &def_bi) in &root_def_blk {
        if poisoned.contains(&root) {
            continue;
        }
        // Ensure `def_bi` is NOT inside any loop (allocated once per function invocation).
        if loop_bodies.values().any(|body| body.contains(&def_bi)) {
            continue;
        }
        non_shrinking.insert(root);
    }

    if non_shrinking.is_empty() {
        return (non_shrinking, eq_len_pairs, vec_max_lens);
    }

    // Collect push blocks per `non_shrinking` root.
    let mut push_blocks: HashMap<LocalId, Vec<usize>> = HashMap::new();
    for (bi, b) in blocks.iter().enumerate() {
        if let Some(MirTerminator::Call {
            func: callee, args, ..
        }) = &b.terminator
        {
            if callee_fn_name(callee).is_some_and(|cn| cn.starts_with("build_hvec_push_")) {
                if let Some(MirValue::Local(vid)) = args.first() {
                    let root = resolve_vec_root(*vid, vec_aliases);
                    if non_shrinking.contains(&root) {
                        push_blocks.entry(root).or_default().push(bi);
                    }
                }
            }
        }
    }

    // Pair lockstep equal-length vectors (`v1` pushed at `b1`, immediately followed unconditionally by `v2` pushed at `b2`).
    let mut roots_vec: Vec<LocalId> = non_shrinking.iter().copied().collect();
    roots_vec.sort_by_key(|r| r.0);
    for i in 0..roots_vec.len() {
        for j in (i + 1)..roots_vec.len() {
            let v1 = roots_vec[i];
            let v2 = roots_vec[j];
            let (Some(p1), Some(p2)) = (push_blocks.get(&v1), push_blocks.get(&v2)) else {
                continue;
            };
            if p1.len() == 1 && p2.len() == 1 {
                let b1 = p1[0];
                let b2 = p2[0];
                if succs[b1] == [b2] && preds[b2] == [b1] {
                    eq_len_pairs.entry(v1).or_default().push((v2, Some(b2)));
                    eq_len_pairs.entry(v2).or_default().push((v1, Some(b2)));
                } else if succs[b2] == [b1] && preds[b1] == [b2] {
                    eq_len_pairs.entry(v1).or_default().push((v2, Some(b1)));
                    eq_len_pairs.entry(v2).or_default().push((v1, Some(b1)));
                }
            }
        }
    }

    // Upper-bound loop trip count `loop_max_trips[hdr]` for loops guarded by `iv < limit` or `iv <= limit`
    // where `iv` starts `>= 0` before the loop and advances by `>= 1` on every backedge!
    let mut single_const: HashMap<LocalId, Option<i128>> = HashMap::new();
    for b in blocks {
        for st in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                let c_opt = match value {
                    MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => Some(*c),
                    MirRValue::Use(MirValue::Local(s)) => single_const.get(s).copied().flatten(),
                    _ => None,
                };
                match single_const.get_mut(dest) {
                    None => {
                        single_const.insert(*dest, c_opt);
                    }
                    Some(slot) => {
                        if *slot != c_opt {
                            *slot = None;
                        }
                    }
                }
            }
        }
        if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
            single_const.insert(*d, None);
        }
    }
    let upper_val = |v: &MirValue| -> Option<i128> {
        match v {
            MirValue::Const(MirConst::Int(c, _)) => Some(*c),
            MirValue::Local(id) => {
                if let Some(Some(c)) = single_const.get(id) {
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

    // Track locals proven `>= 1` everywhere they are assigned (`c >= 1`, or `1 + (x % pos)` / `1 + (x & mask)`).
    let mut nonneg_locals: HashSet<LocalId> = HashSet::new();
    let mut pos1_locals: HashSet<LocalId> = HashSet::new();
    for _pass in 0..16 {
        let prev_nn = nonneg_locals.len();
        let prev_p1 = pos1_locals.len();
        for b in blocks {
            for st in &b.stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    let is_nn = match value {
                        MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => *c >= 0,
                        MirRValue::Use(MirValue::Local(s)) => {
                            nonneg_locals.contains(s)
                                || single_const
                                    .get(s)
                                    .copied()
                                    .flatten()
                                    .is_some_and(|c| c >= 0)
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::BitAnd,
                            left,
                            right,
                        } => {
                            matches!(left, MirValue::Const(MirConst::Int(c, _)) if *c >= 0)
                                || matches!(right, MirValue::Const(MirConst::Int(c, _)) if *c >= 0)
                                || matches!(right, MirValue::Local(m) if single_const.get(m).copied().flatten().is_some_and(|c| c >= 0))
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::Rem,
                            left: MirValue::Local(l),
                            right,
                        } => {
                            nonneg_locals.contains(l)
                                && (matches!(right, MirValue::Const(MirConst::Int(c, _)) if *c > 0)
                                    || matches!(right, MirValue::Local(r) if pos1_locals.contains(r)))
                        }
                        MirRValue::BinaryOp {
                            op: BinOp::Shr | BinOp::Div,
                            left: MirValue::Local(l),
                            right: MirValue::Const(MirConst::Int(c, _)),
                        } => nonneg_locals.contains(l) && *c > 0,
                        MirRValue::BinaryOp {
                            op: BinOp::Add | BinOp::Mul,
                            left,
                            right,
                        } => {
                            let l_nn = matches!(left, MirValue::Const(MirConst::Int(c, _)) if *c >= 0)
                                || matches!(left, MirValue::Local(x) if nonneg_locals.contains(x));
                            let r_nn = matches!(right, MirValue::Const(MirConst::Int(c, _)) if *c >= 0)
                                || matches!(right, MirValue::Local(x) if nonneg_locals.contains(x));
                            l_nn && r_nn
                        }
                        _ => false,
                    };
                    let is_p1 = match value {
                        MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => *c >= 1,
                        MirRValue::Use(MirValue::Local(s)) => pos1_locals.contains(s),
                        MirRValue::BinaryOp {
                            op: BinOp::Add,
                            left,
                            right,
                        } => {
                            let l1 = matches!(left, MirValue::Const(MirConst::Int(c, _)) if *c >= 1)
                                || matches!(left, MirValue::Local(x) if pos1_locals.contains(x));
                            let r1 = matches!(right, MirValue::Const(MirConst::Int(c, _)) if *c >= 1)
                                || matches!(right, MirValue::Local(x) if pos1_locals.contains(x));
                            let l0 = matches!(left, MirValue::Const(MirConst::Int(c, _)) if *c >= 0)
                                || matches!(left, MirValue::Local(x) if nonneg_locals.contains(x));
                            let r0 = matches!(right, MirValue::Const(MirConst::Int(c, _)) if *c >= 0)
                                || matches!(right, MirValue::Local(x) if nonneg_locals.contains(x));
                            (l1 && r0) || (r1 && l0)
                        }
                        _ => false,
                    };
                    if is_nn {
                        nonneg_locals.insert(*dest);
                    }
                    if is_p1 {
                        nonneg_locals.insert(*dest);
                        pos1_locals.insert(*dest);
                    }
                }
            }
        }
        if nonneg_locals.len() == prev_nn && pos1_locals.len() == prev_p1 {
            break;
        }
    }
    // Verify `nonneg_locals` / `pos1_locals` have no negative assignments anywhere!
    for b in blocks {
        for st in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                if matches!(value, MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) if *c < 0)
                    || matches!(
                        value,
                        MirRValue::UnaryOp {
                            op: UnaryOp::Neg,
                            ..
                        }
                    )
                    || matches!(value, MirRValue::BinaryOp { op: BinOp::Sub, .. })
                {
                    nonneg_locals.remove(dest);
                    pos1_locals.remove(dest);
                }
            }
        }
    }

    let mut loop_max_trips: HashMap<usize, i128> = HashMap::new();
    for (&hdr, body) in &loop_bodies {
        let Some(MirTerminator::If {
            cond: MirValue::Local(cid),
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
            .is_some_and(|ei| body.contains(ei));
        if !(then_in && !else_in) {
            continue;
        }
        let mut guard_info: Option<(LocalId, i128)> = None;
        for st in &blocks[hdr].stmts {
            if let MirStmtKind::Assign {
                dest,
                value:
                    MirRValue::BinaryOp {
                        op: gop @ (BinOp::Lt | BinOp::Le),
                        left: MirValue::Local(iv),
                        right,
                    },
            } = &st.kind
            {
                if dest == cid {
                    if let Some(lim) = upper_val(right) {
                        let trips = if matches!(gop, BinOp::Lt) {
                            lim
                        } else {
                            lim.saturating_add(1)
                        };
                        if trips >= 0 {
                            guard_info = Some((*iv, trips));
                        }
                    }
                }
            }
        }
        let Some((iv, max_trips)) = guard_info else {
            continue;
        };
        // Check `iv` is initialized `>= 0` on preheader and inside `body` ONLY updated at latches by `+ step` (`step >= 1`).
        let pre_ok = preds[hdr].iter().filter(|p| !body.contains(p)).all(|&p| {
            blocks[p].stmts.iter().rev().find_map(|st| match &st.kind {
                MirStmtKind::Assign { dest, value } if *dest == iv => Some(match value {
                    MirRValue::Use(MirValue::Const(MirConst::Int(c, _))) => *c >= 0,
                    MirRValue::Use(MirValue::Local(s)) => nonneg_locals.contains(s),
                    _ => false,
                }),
                _ => None,
            }) == Some(true)
        });
        if !pre_ok {
            continue;
        }
        let latches = &header_backs[&hdr];
        let mut step_ok = false;
        let mut bad_iv = false;
        for &bi in body {
            let mut inc_tmps: HashSet<LocalId> = HashSet::new();
            for st in &blocks[bi].stmts {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if let MirRValue::BinaryOp {
                        op: BinOp::Add,
                        left,
                        right,
                    } = value
                    {
                        let is_iv_plus_pos = match (left, right) {
                            (MirValue::Local(l), MirValue::Const(MirConst::Int(c, _)))
                                if *l == iv && *c >= 1 =>
                            {
                                true
                            }
                            (MirValue::Const(MirConst::Int(c, _)), MirValue::Local(r))
                                if *r == iv && *c >= 1 =>
                            {
                                true
                            }
                            (MirValue::Local(l), MirValue::Local(r))
                                if *l == iv && pos1_locals.contains(r) =>
                            {
                                true
                            }
                            (MirValue::Local(l), MirValue::Local(r))
                                if *r == iv && pos1_locals.contains(l) =>
                            {
                                true
                            }
                            _ => false,
                        };
                        if is_iv_plus_pos {
                            inc_tmps.insert(*dest);
                        }
                    }
                    if *dest == iv {
                        if !latches.contains(&bi) {
                            bad_iv = true;
                        } else if matches!(value, MirRValue::Use(MirValue::Local(t)) if inc_tmps.contains(t))
                            || inc_tmps.contains(dest)
                        {
                            step_ok = true;
                        } else {
                            bad_iv = true;
                        }
                    }
                }
            }
        }
        if step_ok && !bad_iv {
            loop_max_trips.insert(hdr, max_trips);
        }
    }

    for (&root, pbs) in &push_blocks {
        let mut total_max: i128 = 0;
        let mut bounded = true;
        for &pb in pbs {
            let mut site_prod: i128 = 1;
            for (&hdr, body) in &loop_bodies {
                if body.contains(&pb) {
                    if let Some(&mt) = loop_max_trips.get(&hdr) {
                        if let Some(p) = site_prod.checked_mul(mt) {
                            site_prod = p;
                        } else {
                            bounded = false;
                            break;
                        }
                    } else {
                        bounded = false;
                        break;
                    }
                }
            }
            if !bounded {
                break;
            }
            if let Some(s) = total_max.checked_add(site_prod) {
                total_max = s;
            } else {
                bounded = false;
                break;
            }
        }
        if bounded && total_max <= (i32::MAX as i128) {
            vec_max_lens.insert(root, total_max);
        }
    }

    // Enroll immutable `BuildString` / `&str` (`Ptr(BuildString)`) roots into `non_shrinking`
    // so `build_string_len(*s)` feeds the relational `i < len(s)` / binary-search bounds prover!
    let is_bstr = |ty: &MirType| matches!(ty, MirType::Struct(s) if s.as_ref() == "BuildString");
    let mut str_def_counts: HashMap<LocalId, usize> = HashMap::new();
    let mut str_mutated: HashSet<LocalId> = HashSet::new();
    for b in blocks {
        for st in &b.stmts {
            match &st.kind {
                MirStmtKind::Assign { dest, value } => {
                    *str_def_counts.entry(*dest).or_insert(0) += 1;
                    if let MirRValue::Ref {
                        is_mut: true,
                        place,
                    }
                    | MirRValue::AddressOf {
                        is_mut: true,
                        place,
                    } = value
                    {
                        str_mutated.insert(resolve_vec_root(place.local, vec_aliases));
                    }
                }
                MirStmtKind::DerefAssign { ptr, .. }
                | MirStmtKind::FieldDerefAssign { ptr, .. } => {
                    str_mutated.insert(resolve_vec_root(*ptr, vec_aliases));
                }
                _ => {}
            }
        }
    }
    for (li, loc) in func.locals.iter().enumerate() {
        let lid = LocalId(li as u32);
        if resolve_vec_root(lid, vec_aliases) != lid {
            continue;
        }
        let is_str_root =
            is_bstr(&loc.ty) || matches!(&loc.ty, MirType::Ptr(inner) if is_bstr(inner.as_ref()));
        if !is_str_root || str_mutated.contains(&lid) {
            continue;
        }
        let defs = str_def_counts.get(&lid).copied().unwrap_or(0);
        if (loc.is_param && defs == 0) || (!loc.is_param && defs == 1) {
            non_shrinking.insert(lid);
        }
    }

    (non_shrinking, eq_len_pairs, vec_max_lens)
}

struct FnSummary {
    safe_ops: HashMap<(u32, usize), SafeOp>,
    safe_vec_stmts: HashSet<(u32, usize)>,
    safe_vec_calls: HashSet<u32>,
    speculatable_vec_stmts: HashSet<(u32, usize)>,
    speculatable_vec_calls: HashSet<u32>,
    ret_iv: Option<Interval>,
    calls: Vec<(
        String,
        Vec<Option<Interval>>,
        Vec<Option<Interval>>,
        Vec<Option<usize>>,
    )>,
    /// Updated element ranges for Vec parameters (indexed by param position).
    vec_param_out: Vec<Option<Interval>>,
    vec_max_lens: HashMap<LocalId, usize>,
    vec_reserve_caps: HashMap<LocalId, usize>,
    vec_narrow_widths: HashMap<LocalId, NarrowIntWidth>,
    const_params: HashMap<LocalId, i128>,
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
    non_resizing_fns: &HashSet<String>,
    leaf_fns: &HashMap<String, &MirFunction>,
    allow_unanalyzed_top: bool,
    collect_safe: bool,
) -> FnSummary {
    let mut safe_ops = HashMap::new();
    let mut safe_vec_stmts = HashSet::new();
    let mut safe_vec_calls = HashSet::new();
    let mut speculatable_vec_stmts = HashSet::new();
    let mut speculatable_vec_calls = HashSet::new();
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
            speculatable_vec_stmts,
            speculatable_vec_calls,
            ret_iv,
            calls,
            vec_param_out: vec![None; param_count],
            vec_max_lens: HashMap::new(),
            vec_reserve_caps: HashMap::new(),
            vec_narrow_widths: HashMap::new(),
            const_params: HashMap::new(),
        };
    };
    if blocks.is_empty() {
        return FnSummary {
            safe_ops,
            safe_vec_stmts,
            safe_vec_calls,
            speculatable_vec_stmts,
            speculatable_vec_calls,
            ret_iv,
            calls,
            vec_param_out: vec![None; param_count],
            vec_max_lens: HashMap::new(),
            vec_reserve_caps: HashMap::new(),
            vec_narrow_widths: HashMap::new(),
            const_params: HashMap::new(),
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
    let butterfly_tiles = compute_butterfly_tiles(blocks, &block_index, &backedges, &escaped);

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

    let vec_min_lens = compute_vec_min_lens(
        func,
        blocks,
        &block_index,
        &backedges,
        &entry_vars,
        &vec_aliases,
        vec_len_in,
        non_resizing_fns,
    );
    let (non_shrinking_vecs, eq_len_pairs, vec_max_lens) = compute_monotonic_vec_relations(
        func,
        blocks,
        &block_index,
        &backedges,
        &entry_vars,
        &vec_aliases,
        non_resizing_fns,
    );

    // Run up to 3 passes if vec_elems grows during intra-procedural analysis (so loop_clamps
    // and reads see converged vec_elems).
    let mut block_in: Vec<Option<State>> = vec![None; blocks.len()];
    let mut prev_vec_elems: HashMap<LocalId, Option<Interval>> = HashMap::new();
    let mut vec_elems_le_len: HashMap<LocalId, Option<HashSet<LocalId>>> = HashMap::new();
    let mut prev_vec_elems_le_len: HashMap<LocalId, Option<HashSet<LocalId>>> = HashMap::new();
    let mut used_converged_clamps = false;
    for _vec_pass in 0..4 {
        let loop_clamps = compute_loop_clamps(
            func,
            blocks,
            &block_index,
            &backedges,
            &entry_vars,
            &vec_aliases,
            &vec_elems,
            ret_summaries,
            leaf_fns,
            &tops,
            &escaped,
            if used_converged_clamps {
                Some(&block_in)
            } else {
                None
            },
        );

        block_in = vec![None; blocks.len()];
        let mut visits: Vec<u32> = vec![0; blocks.len()];
        let mut worklist: VecDeque<usize> = VecDeque::new();
        let mut in_worklist: Vec<bool> = vec![false; blocks.len()];

        block_in[0] = Some(State {
            vars: entry_vars.clone(),
            bools: HashMap::new(),
            le_pairs: Vec::new(),
            lt_pairs: Vec::new(),
            nonzero: Vec::new(),
            not_both_zero: Vec::new(),
            shift_src: HashMap::new(),
            div_src: HashMap::new(),
            add_const_src: HashMap::new(),
            half_of: HashMap::new(),
            double_of: HashMap::new(),
            const_div_by: HashMap::new(),
            sum_src: HashMap::new(),
            zero_equiv: HashMap::new(),
            copy_of: HashMap::new(),
            le_vec_len: Vec::new(),
            lt_vec_len: Vec::new(),
            diff_src: HashMap::new(),
        });
        worklist.push_back(0);
        in_worklist[0] = true;

        // Fixed-point iteration: only widen on true DFS backedges after 16 visits.
        const WIDEN_AFTER: u32 = 16;
        let max_steps = blocks.len().saturating_mul(256).max(2048);
        let mut steps = 0usize;

        while let Some(bi) = worklist.pop_front() {
            in_worklist[bi] = false;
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
                    speculatable_vec_stmts: HashSet::new(),
                    speculatable_vec_calls: HashSet::new(),
                    ret_iv: ret_top,
                    calls: Vec::new(),
                    vec_param_out: func
                        .locals
                        .iter()
                        .filter(|l| l.is_param)
                        .map(|l| vec_elem_int_bounds(&l.ty))
                        .collect(),
                    vec_max_lens: HashMap::new(),
                    vec_reserve_caps: HashMap::new(),
                    vec_narrow_widths: HashMap::new(),
                    const_params: HashMap::new(),
                };
            }
            let Some(mut state) = block_in[bi].clone() else {
                continue;
            };
            let block = &blocks[bi];
            for stmt in &block.stmts {
                step_stmt(
                    &stmt.kind,
                    bi,
                    &mut state,
                    func,
                    &tops,
                    &escaped,
                    &vec_aliases,
                    &mut vec_elems,
                    &non_shrinking_vecs,
                    &eq_len_pairs,
                    &vec_max_lens,
                    &mut vec_elems_le_len,
                    &butterfly_tiles,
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
                        if !in_worklist[ti] {
                            in_worklist[ti] = true;
                            worklist.push_back(ti);
                        }
                    }
                    Some(existing) => {
                        let is_backedge = backedges.contains(&(bi, ti));
                        if is_backedge {
                            visits[ti] = visits[ti].saturating_add(1);
                        }
                        let widen = is_backedge && visits[ti] >= WIDEN_AFTER;
                        if existing.join_with(&edge_state, widen, &tops, &thresholds, &loop_clamps)
                            && !in_worklist[ti]
                        {
                            in_worklist[ti] = true;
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
                        if name == "Vec_new" || name.starts_with("build_hvec_new_") {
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
                                let val_le_targets: HashSet<LocalId> = match &args[1] {
                                    MirValue::Local(x) => non_shrinking_vecs
                                        .iter()
                                        .copied()
                                        .filter(|&tv| state.has_le_vec_len(*x, tv))
                                        .collect(),
                                    _ => HashSet::new(),
                                };
                                let rel_slot = vec_elems_le_len.entry(root).or_insert(None);
                                *rel_slot = Some(match rel_slot.take() {
                                    None => val_le_targets,
                                    Some(mut cur) => {
                                        cur.retain(|tv| val_le_targets.contains(tv));
                                        cur
                                    }
                                });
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
                                let val_le_targets: HashSet<LocalId> = match &args[2] {
                                    MirValue::Local(x) => non_shrinking_vecs
                                        .iter()
                                        .copied()
                                        .filter(|&tv| state.has_le_vec_len(*x, tv))
                                        .collect(),
                                    _ => HashSet::new(),
                                };
                                let rel_slot = vec_elems_le_len.entry(root).or_insert(None);
                                *rel_slot = Some(match rel_slot.take() {
                                    None => val_le_targets,
                                    Some(mut cur) => {
                                        cur.retain(|tv| val_le_targets.contains(tv));
                                        cur
                                    }
                                });
                            }
                        } else if name.starts_with("build_hvec_get_")
                            || name == "build_hvec_len"
                            || name == "build_string_len"
                        {
                            // Read-only Vec/String op; handled below for dest.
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
                                } else if n == "build_hvec_len" {
                                    if let Some(MirValue::Local(vid)) = args.first() {
                                        let root = resolve_vec_root(*vid, &vec_aliases);
                                        if let Some(&max_l) = vec_max_lens.get(&root) {
                                            return Some(Interval { lo: 0, hi: max_l });
                                        }
                                    }
                                } else if n == "build_string_len" {
                                    return Some(Interval {
                                        lo: 0,
                                        hi: i64::MAX as i128,
                                    });
                                }
                                None
                            });
                            // Context-sensitive evaluation for small acyclic pure leaf helpers
                            // (e.g. `iabs`, `imax`, `imin`, `sin_q16`, `octa_encode`) so disjoint
                            // call sites do not widen each other.
                            let leaf_iv = if hvec_get_iv.is_none() {
                                cname.and_then(|n| leaf_fns.get(n)).and_then(|&lf| {
                                    let arg_ivs: Vec<Option<Interval>> =
                                        args.iter().map(|a| eval_value(a, &state, &tops)).collect();
                                    let mut sub_leafs = leaf_fns.clone();
                                    sub_leafs.remove(lf.name.as_ref());
                                    let empty_r = HashMap::new();
                                    let empty_v = HashMap::new();
                                    let empty_c = HashSet::new();
                                    analyze_function_with(
                                        lf,
                                        Some(&arg_ivs),
                                        None,
                                        None,
                                        &empty_r,
                                        &empty_v,
                                        &empty_c,
                                        &empty_c,
                                        &sub_leafs,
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
                        let prune_d = |bf: &mut BoolFact| {
                            if let BoolFact::Refine {
                                ivs,
                                le_pairs,
                                lt_pairs,
                                nonzero,
                                not_both_zero,
                            } = bf
                            {
                                ivs.retain(|(id, _)| id != d);
                                le_pairs.retain(|(a, b)| a != d && b != d);
                                lt_pairs.retain(|(a, b)| a != d && b != d);
                                nonzero.retain(|id| id != d);
                                not_both_zero.retain(|(a, b)| a != d && b != d);
                            }
                        };
                        for (_, (t, f)) in state.bools.iter_mut() {
                            prune_d(t);
                            prune_d(f);
                        }
                        state.bools.retain(|_, (t, f)| !t.is_top() || !f.is_top());
                        state.clear_local_rels(*d);
                        if !escaped.contains(d) {
                            if let Some(n) = cname {
                                if n == "build_hvec_len" || n == "build_string_len" {
                                    if let Some(MirValue::Local(vid)) = args.first() {
                                        let root = resolve_vec_root(*vid, &vec_aliases);
                                        if non_shrinking_vecs.contains(&root) {
                                            state.le_vec_len.push((*d, root));
                                            if let Some(eqs) = eq_len_pairs.get(&root) {
                                                for &(eq_v, excl_bi) in eqs {
                                                    if excl_bi != Some(bi)
                                                        && !state.le_vec_len.contains(&(*d, eq_v))
                                                    {
                                                        state.le_vec_len.push((*d, eq_v));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else if n.starts_with("build_hvec_get_") {
                                    if let Some(MirValue::Local(vid)) = args.first() {
                                        let root = resolve_vec_root(*vid, &vec_aliases);
                                        if let Some(Some(tvs)) = vec_elems_le_len.get(&root) {
                                            for &tv in tvs {
                                                if !state.le_vec_len.contains(&(*d, tv)) {
                                                    state.le_vec_len.push((*d, tv));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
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

        if vec_elems == prev_vec_elems && vec_elems_le_len == prev_vec_elems_le_len {
            if used_converged_clamps || backedges.is_empty() {
                break;
            }
            used_converged_clamps = true;
            continue;
        }
        prev_vec_elems = vec_elems.clone();
        prev_vec_elems_le_len = vec_elems_le_len.clone();
    }

    // Final pass over the converged fixed point to collect safe ops, safe vec bounds, return range, and call args.
    let ret_top = match func.sig.ret {
        MirType::Int(sz, signed) => int_type_bounds(sz, signed),
        _ => None,
    };
    let mut block_out_unrefined: Vec<Option<State>> = vec![None; blocks.len()];
    let mut block_preds: Vec<Vec<usize>> = vec![Vec::new(); blocks.len()];
    if collect_safe {
        let mut tmp_ve = vec_elems.clone();
        let mut tmp_vrel = vec_elems_le_len.clone();
        for (bi, blk) in blocks.iter().enumerate() {
            let mut add_p = |tid: u32| {
                if let Some(&ti) = block_index.get(&tid) {
                    block_preds[ti].push(bi);
                }
            };
            match &blk.terminator {
                Some(MirTerminator::Goto(t)) => add_p(t.0),
                Some(MirTerminator::If {
                    then_block,
                    else_block,
                    ..
                }) => {
                    add_p(then_block.0);
                    add_p(else_block.0);
                }
                Some(MirTerminator::Call {
                    target: Some(t), ..
                }) => add_p(t.0),
                Some(MirTerminator::Switch {
                    targets, default, ..
                }) => {
                    for (_, t) in targets {
                        add_p(t.0);
                    }
                    add_p(default.0);
                }
                Some(MirTerminator::Drop { target, .. })
                | Some(MirTerminator::Assert { target, .. }) => add_p(target.0),
                _ => {}
            }
            if let Some(mut st_end) = block_in[bi].clone() {
                for st in &blk.stmts {
                    step_stmt(
                        &st.kind,
                        bi,
                        &mut st_end,
                        func,
                        &tops,
                        &escaped,
                        &vec_aliases,
                        &mut tmp_ve,
                        &non_shrinking_vecs,
                        &eq_len_pairs,
                        &vec_max_lens,
                        &mut tmp_vrel,
                        &butterfly_tiles,
                        None,
                    );
                }
                block_out_unrefined[bi] = Some(st_end);
            }
        }
    }

    let mut dummy_vec_elems = vec_elems.clone();
    let mut dummy_vec_rels = vec_elems_le_len.clone();
    for (bi, block) in blocks.iter().enumerate() {
        let Some(mut state) = block_in[bi].clone() else {
            continue;
        };
        let blk_vec_lens = &vec_min_lens[bi];
        let mut spec_state: Option<State> = if collect_safe && !block_preds[bi].is_empty() {
            let mut joined: Option<State> = None;
            let mut all_have = true;
            let empty_clamps = HashMap::new();
            for &p in &block_preds[bi] {
                if let Some(pst) = &block_out_unrefined[p] {
                    match &mut joined {
                        None => joined = Some(pst.clone()),
                        Some(acc) => {
                            acc.join_with(pst, false, &tops, &thresholds, &empty_clamps);
                        }
                    }
                } else {
                    all_have = false;
                    break;
                }
            }
            if all_have {
                joined
            } else {
                None
            }
        } else {
            None
        };

        for (si, stmt) in block.stmts.iter().enumerate() {
            if collect_safe {
                // Check if Vec / fixed-Array / BuildString IndexAccess or IndexStore is proven in-bounds (`0 <= idx < len`).
                let vec_access: Option<(&MirValue, &MirValue)> = match &stmt.kind {
                    MirStmtKind::Assign {
                        value: MirRValue::IndexAccess { base, index, .. },
                        ..
                    } => Some((base, index)),
                    MirStmtKind::IndexStore {
                        base, index, value, ..
                    } if !matches!(value, MirRValue::IndexAccess { .. }) => Some((base, index)),
                    _ => None,
                };
                if let Some((MirValue::Local(vid), idx_val)) = vec_access {
                    if let Some(MirType::Array(_, arr_len)) =
                        func.locals.get(vid.0 as usize).map(|l| &l.ty)
                    {
                        if let Some(idx_iv) = eval_value(idx_val, &state, &tops) {
                            if idx_iv.lo >= 0 && idx_iv.hi < (*arr_len as i128) {
                                safe_vec_stmts.insert((block.id.0, si));
                            }
                        }
                    } else {
                        let root = resolve_vec_root(*vid, &vec_aliases);
                        if let Some(idx_iv) = eval_value(idx_val, &state, &tops) {
                            let min_ok = blk_vec_lens
                                .get(&root)
                                .is_some_and(|&min_l| idx_iv.hi < (min_l as i128));
                            let le_lb_ok = state.le_vec_len.iter().any(|&(x, vr)| {
                                vr == root
                                    && state
                                        .vars
                                        .get(x.0 as usize)
                                        .copied()
                                        .flatten()
                                        .is_some_and(|xiv| idx_iv.hi < xiv.lo)
                            });
                            let lt_lb_ok = state.lt_vec_len.iter().any(|&(x, vr)| {
                                vr == root
                                    && state
                                        .vars
                                        .get(x.0 as usize)
                                        .copied()
                                        .flatten()
                                        .is_some_and(|xiv| idx_iv.hi <= xiv.lo)
                            });
                            let rel_ok = match idx_val {
                                MirValue::Local(ix) => {
                                    if state.has_lt_vec_len(*ix, root) {
                                        true
                                    } else {
                                        let (ix_b, ix_c) = state
                                            .add_const_src
                                            .get(ix)
                                            .copied()
                                            .unwrap_or_else(|| (state.resolve_copy(*ix), 0));
                                        let via_lt = state.lt_vec_len.iter().any(|&(t, vr)| {
                                            if vr != root {
                                                return false;
                                            }
                                            let (tb, tc) = state
                                                .add_const_src
                                                .get(&t)
                                                .copied()
                                                .unwrap_or_else(|| (state.resolve_copy(t), 0));
                                            tb == ix_b && ix_c <= tc
                                        });
                                        let via_le = state.le_vec_len.iter().any(|&(t, vr)| {
                                            if vr != root {
                                                return false;
                                            }
                                            let (tb, tc) = state
                                                .add_const_src
                                                .get(&t)
                                                .copied()
                                                .unwrap_or_else(|| (state.resolve_copy(t), 0));
                                            tb == ix_b && ix_c < tc
                                        });
                                        via_lt || via_le
                                    }
                                }
                                _ => false,
                            };
                            if idx_iv.lo >= 0 && (min_ok || le_lb_ok || lt_lb_ok || rel_ok) {
                                safe_vec_stmts.insert((block.id.0, si));
                            }
                        }
                        if let (Some(sst), Some(&min_l)) = (&spec_state, blk_vec_lens.get(&root)) {
                            if let Some(s_iv) = eval_value(idx_val, sst, &tops) {
                                if s_iv.lo >= 0 && s_iv.hi < (min_l as i128) {
                                    speculatable_vec_stmts.insert((block.id.0, si));
                                }
                            }
                        }
                    }
                }
                if let Some(sst) = &mut spec_state {
                    step_stmt(
                        &stmt.kind,
                        bi,
                        sst,
                        func,
                        &tops,
                        &escaped,
                        &vec_aliases,
                        &mut dummy_vec_elems,
                        &non_shrinking_vecs,
                        &eq_len_pairs,
                        &vec_max_lens,
                        &mut dummy_vec_rels,
                        &butterfly_tiles,
                        None,
                    );
                }
                let mut safe = None;
                step_stmt(
                    &stmt.kind,
                    bi,
                    &mut state,
                    func,
                    &tops,
                    &escaped,
                    &vec_aliases,
                    &mut dummy_vec_elems,
                    &non_shrinking_vecs,
                    &eq_len_pairs,
                    &vec_max_lens,
                    &mut dummy_vec_rels,
                    &butterfly_tiles,
                    Some(&mut safe),
                );
                if let Some(op) = safe {
                    safe_ops.insert((block.id.0, si), op);
                }
            } else {
                step_stmt(
                    &stmt.kind,
                    bi,
                    &mut state,
                    func,
                    &tops,
                    &escaped,
                    &vec_aliases,
                    &mut dummy_vec_elems,
                    &non_shrinking_vecs,
                    &eq_len_pairs,
                    &vec_max_lens,
                    &mut dummy_vec_rels,
                    &butterfly_tiles,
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
                func: callee,
                args,
                dest,
                ..
            }) => {
                if let Some(name) = callee_fn_name(callee) {
                    if collect_safe
                        && (name.starts_with("build_hvec_get_")
                            || name.starts_with("build_hvec_set_"))
                        && args.len() >= 2
                    {
                        if let MirValue::Local(vid) = &args[0] {
                            let root = resolve_vec_root(*vid, &vec_aliases);
                            if let Some(idx_iv) = eval_value(&args[1], &state, &tops) {
                                let min_ok = blk_vec_lens
                                    .get(&root)
                                    .is_some_and(|&min_l| idx_iv.hi < (min_l as i128));
                                let rel_ok = matches!(
                                    &args[1],
                                    MirValue::Local(ix) if state.has_lt_vec_len(*ix, root)
                                );
                                if idx_iv.lo >= 0 && (min_ok || rel_ok) {
                                    safe_vec_calls.insert(block.id.0);
                                }
                            }
                            if name.starts_with("build_hvec_get_") {
                                if let (Some(sst), Some(&min_l)) =
                                    (&spec_state, blk_vec_lens.get(&root))
                                {
                                    if let Some(s_iv) = eval_value(&args[1], sst, &tops) {
                                        if s_iv.lo >= 0 && s_iv.hi < (min_l as i128) {
                                            speculatable_vec_calls.insert(block.id.0);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let _ = dest;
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

    let mut out_vec_max_lens = HashMap::new();
    let mut out_vec_reserve_caps = HashMap::new();
    let mut out_vec_narrow = HashMap::new();
    let mut out_const_params = HashMap::new();
    if collect_safe {
        // Preserve 64-bit affine stride/index multiplies for GCC SCEV & unroll-and-jam:
        // narrowing `i * nj` or `k * nj` to `(uint32_t)i * (uint32_t)nj` breaks linear IV
        // recognition without saving instructions on scalar outer-loop index math.
        let mut index_locals: HashSet<LocalId> = HashSet::new();
        for b in blocks {
            for st in &b.stmts {
                match &st.kind {
                    MirStmtKind::Assign {
                        value:
                            MirRValue::IndexAccess {
                                index: MirValue::Local(ix),
                                ..
                            },
                        ..
                    }
                    | MirStmtKind::IndexStore {
                        index: MirValue::Local(ix),
                        ..
                    } => {
                        index_locals.insert(*ix);
                    }
                    _ => {}
                }
            }
            if let Some(MirTerminator::Call {
                func: callee, args, ..
            }) = &b.terminator
            {
                if callee_fn_name(callee).is_some_and(|n| {
                    n.starts_with("build_hvec_get_") || n.starts_with("build_hvec_set_")
                }) {
                    if let Some(MirValue::Local(ix)) = args.get(1) {
                        index_locals.insert(*ix);
                    }
                }
            }
        }
        for _ in 0..8 {
            let before = index_locals.len();
            for b in blocks {
                for st in &b.stmts {
                    if let MirStmtKind::Assign { dest, value } = &st.kind {
                        if index_locals.contains(dest) {
                            match value {
                                MirRValue::Use(MirValue::Local(s)) => {
                                    index_locals.insert(*s);
                                }
                                MirRValue::BinaryOp {
                                    op: BinOp::Add | BinOp::Sub | BinOp::Mul,
                                    left,
                                    right,
                                } => {
                                    if let MirValue::Local(l) = left {
                                        index_locals.insert(*l);
                                    }
                                    if let MirValue::Local(r) = right {
                                        index_locals.insert(*r);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            if index_locals.len() == before {
                break;
            }
        }
        for b in blocks {
            for (si, st) in b.stmts.iter().enumerate() {
                if let MirStmtKind::Assign { dest, .. } = &st.kind {
                    if index_locals.contains(dest) {
                        if let Some(op) = safe_ops.get_mut(&(b.id.0, si)) {
                            if matches!(op, SafeOp::NarrowU32Mul | SafeOp::NarrowI32Mul) {
                                *op = SafeOp::PlainArith;
                            }
                        }
                    }
                }
            }
        }

        for (&root, &ml) in &vec_max_lens {
            if ml >= 1 {
                if let Ok(cap) = usize::try_from(ml) {
                    out_vec_max_lens.insert(root, cap);
                }
            }
        }
        for (li, loc) in func.locals.iter().enumerate() {
            if !loc.is_param && matches!(loc.ty, MirType::Vec(_)) {
                let lid = LocalId(li as u32);
                let root = resolve_vec_root(lid, &vec_aliases);
                if lid != root {
                    if let Some(&cap) = out_vec_max_lens.get(&root) {
                        out_vec_max_lens.entry(lid).or_insert(cap);
                    }
                }
            }
        }
        // Compute pre-reserve capacity hints for non-loop-allocated `Vec::new()` calls
        // from proven min/max lengths so large static-size Vecs allocate once without realloc.
        let mut loop_blk_set: HashSet<usize> = HashSet::new();
        if !backedges.is_empty() {
            let n = blocks.len();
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
            for &(src, hdr) in &backedges {
                let mut body: HashSet<usize> = HashSet::from([hdr]);
                let mut stack: Vec<usize> = Vec::new();
                if body.insert(src) {
                    stack.push(src);
                }
                while let Some(u) = stack.pop() {
                    for &p in &preds[u] {
                        if body.insert(p) {
                            stack.push(p);
                        }
                    }
                }
                loop_blk_set.extend(body);
            }
        }
        let mut max_min_len: HashMap<LocalId, usize> = HashMap::new();
        for blk_map in &vec_min_lens {
            for (&vid, &ml) in blk_map {
                let e = max_min_len.entry(vid).or_insert(0);
                if ml > *e {
                    *e = ml;
                }
            }
        }
        // Also map `Vec_new` temp `d` through direct single copies (`v = d`) to root.
        let mut copy_to_dest: HashMap<LocalId, LocalId> = HashMap::new();
        for b in blocks {
            for st in &b.stmts {
                if let MirStmtKind::Assign {
                    dest,
                    value: MirRValue::Use(MirValue::Local(src)),
                } = &st.kind
                {
                    if func
                        .locals
                        .get(dest.0 as usize)
                        .is_some_and(|l| matches!(l.ty, MirType::Vec(_)))
                    {
                        copy_to_dest.insert(*src, *dest);
                    }
                }
            }
        }
        for (bi, b) in blocks.iter().enumerate() {
            if loop_blk_set.contains(&bi) {
                continue;
            }
            if let Some(MirTerminator::Call {
                func: callee,
                args,
                dest: Some(d),
                ..
            }) = &b.terminator
            {
                if args.is_empty()
                    && callee_fn_name(callee)
                        .is_some_and(|cn| cn == "Vec_new" || cn.starts_with("build_hvec_new_"))
                {
                    let root = resolve_vec_root(*d, &vec_aliases);
                    let mut cap = out_vec_max_lens
                        .get(d)
                        .or_else(|| out_vec_max_lens.get(&root))
                        .copied()
                        .unwrap_or(0);
                    cap = cap.max(max_min_len.get(d).copied().unwrap_or(0));
                    cap = cap.max(max_min_len.get(&root).copied().unwrap_or(0));
                    if let Some(&v) = copy_to_dest.get(d) {
                        let vr = resolve_vec_root(v, &vec_aliases);
                        cap = cap.max(out_vec_max_lens.get(&v).copied().unwrap_or(0));
                        cap = cap.max(out_vec_max_lens.get(&vr).copied().unwrap_or(0));
                        cap = cap.max(max_min_len.get(&v).copied().unwrap_or(0));
                        cap = cap.max(max_min_len.get(&vr).copied().unwrap_or(0));
                    }
                    if (16..=4_194_304).contains(&cap) {
                        out_vec_reserve_caps.insert(*d, cap);
                    }
                }
            }
        }
        for (&root, iv_opt) in &vec_elems {
            let Some(iv) = iv_opt else {
                continue;
            };
            let is_i64_vec = matches!(
                func.locals.get(root.0 as usize).map(|l| &l.ty),
                Some(MirType::Vec(elem)) if matches!(elem.as_ref(), MirType::Int(IntSize::I64, true))
            );
            if !is_i64_vec {
                continue;
            }
            let nw = if iv.lo >= 0 && iv.hi <= 255 {
                Some(NarrowIntWidth::U8)
            } else if iv.lo >= -128 && iv.hi <= 127 {
                Some(NarrowIntWidth::I8)
            } else if iv.lo >= 0 && iv.hi <= 65535 {
                Some(NarrowIntWidth::U16)
            } else if iv.lo >= -32768 && iv.hi <= 32767 {
                Some(NarrowIntWidth::I16)
            } else if iv.lo >= 0 && iv.hi <= (u32::MAX as i128) {
                Some(NarrowIntWidth::U32)
            } else if iv.lo >= (i32::MIN as i128) && iv.hi <= (i32::MAX as i128) {
                Some(NarrowIntWidth::I32)
            } else {
                None
            };
            if let Some(w) = nw {
                out_vec_narrow.insert(root, w);
            }
        }
        for (li, loc) in func.locals.iter().enumerate() {
            if !loc.is_param && matches!(loc.ty, MirType::Vec(_)) {
                let lid = LocalId(li as u32);
                let root = resolve_vec_root(lid, &vec_aliases);
                if lid != root {
                    if let Some(&w) = out_vec_narrow.get(&root) {
                        out_vec_narrow.entry(lid).or_insert(w);
                    }
                }
            }
        }
        for (li, loc) in func.locals.iter().enumerate() {
            if loc.is_param && !escaped.contains(&loc.id) {
                if let Some(Some(iv)) = entry_vars.get(li) {
                    if iv.lo == iv.hi {
                        out_const_params.insert(loc.id, iv.lo);
                    }
                }
            }
        }
    }

    FnSummary {
        safe_ops,
        safe_vec_stmts,
        safe_vec_calls,
        speculatable_vec_stmts,
        speculatable_vec_calls,
        ret_iv,
        calls,
        vec_param_out,
        vec_max_lens: out_vec_max_lens,
        vec_reserve_caps: out_vec_reserve_caps,
        vec_narrow_widths: out_vec_narrow,
        const_params: out_const_params,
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

    // Identify small acyclic pure leaf DAG functions (<= 40 blocks, no backedges, returning an
    // integer, calling only earlier DAG layers of `leaf_fns`) for context-sensitive call-site evaluation.
    let mut leaf_fns: HashMap<String, &MirFunction> = HashMap::new();
    for _dag_layer in 0..3 {
        let prev_layer = leaf_fns.clone();
        for f in &module.functions {
            let fname = f.name.as_ref();
            if leaf_fns.contains_key(fname)
                || !closed_fns.contains(fname)
                || !matches!(f.sig.ret, MirType::Int(..))
            {
                continue;
            }
            let Some(blocks) = &f.blocks else {
                continue;
            };
            if blocks.is_empty() || blocks.len() > 40 {
                continue;
            }
            let calls_only_prev_leafs = blocks.iter().all(|b| match &b.terminator {
                Some(MirTerminator::Call { func: c, .. }) => {
                    callee_fn_name(c).is_some_and(|cn| cn != fname && prev_layer.contains_key(cn))
                }
                _ => true,
            });
            if !calls_only_prev_leafs {
                continue;
            }
            let bidx: HashMap<u32, usize> = blocks
                .iter()
                .enumerate()
                .map(|(i, b)| (b.id.0, i))
                .collect();
            if compute_backedges(blocks, &bidx).is_empty() {
                leaf_fns.insert(fname.to_string(), f);
            }
        }
    }

    let plain_structs = super::vec_hoist_stores::plain_structs(module);
    let non_resizing_fns = super::vec_hoist::param_non_resizing_functions(module, &plain_structs);

    // param_in[fn_name] = vec of joined arg intervals once at least one call is observed.
    let mut param_in: HashMap<String, Vec<Option<Interval>>> = HashMap::new();
    let mut vec_param_in: HashMap<String, Vec<Option<Interval>>> = HashMap::new();
    let mut vec_len_in: HashMap<String, Vec<Option<usize>>> = HashMap::new();
    let mut vec_param_out: HashMap<String, Vec<Option<Interval>>> = HashMap::new();
    let mut ret_out: HashMap<String, Option<Interval>> = HashMap::new();

    // Non-closed functions start with TOP parameters and unknown (None) Vec lengths.
    for f in &module.functions {
        if f.blocks.is_none() {
            continue;
        }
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

    let total_module_blocks: usize = module
        .functions
        .iter()
        .filter_map(|f| f.blocks.as_ref().map(|b| b.len()))
        .sum();
    let is_massive = total_module_blocks > 1_500;
    let max_ipa_rounds = if is_massive { 0 } else { 24 };

    let mut converged = false;
    for round in 0..max_ipa_rounds {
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
                &non_resizing_fns,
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
    let empty_leafs = HashMap::new();
    let active_leafs = if is_massive { &empty_leafs } else { &leaf_fns };
    for f in &module.functions {
        let Some(ref f_blocks) = f.blocks else {
            continue;
        };
        if is_massive && f_blocks.len() > 800 {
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
                &non_resizing_fns,
                active_leafs,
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
                &non_resizing_fns,
                active_leafs,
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
            out.safe_vec_calls
                .insert(fname.clone(), summary.safe_vec_calls);
        }
        if !summary.speculatable_vec_stmts.is_empty() {
            out.speculatable_vec_stmts
                .insert(fname.clone(), summary.speculatable_vec_stmts);
        }
        if !summary.speculatable_vec_calls.is_empty() {
            out.speculatable_vec_calls
                .insert(fname.clone(), summary.speculatable_vec_calls);
        }
        if !summary.vec_max_lens.is_empty() {
            out.vec_max_lens.insert(fname.clone(), summary.vec_max_lens);
        }
        if !summary.vec_reserve_caps.is_empty() {
            out.vec_reserve_caps
                .insert(fname.clone(), summary.vec_reserve_caps);
        }
        if !summary.vec_narrow_widths.is_empty() {
            out.vec_narrow_widths
                .insert(fname.clone(), summary.vec_narrow_widths);
        }
        if !summary.const_params.is_empty() {
            out.const_params.insert(fname, summary.const_params);
        }
    }
    out
}
