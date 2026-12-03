//! Vector reads and writes as plain C array accesses, with safety checks preserved
//! unless statically proven in-bounds by `int_range`.
//!
//! At `-O 0..1`, hoists vector parameters (`&Vec<T>`, `&mut Vec<T>`, `Vec<T>`) in
//! functions that make only pure math / element-only calls and cannot replace a
//! vector handle.
//!
//! At `-O 2..3`, additionally:
//! - Recognizes `param_non_resizing` callees (functions that may format/print or
//!   allocate/push their own fresh local `Vec`s without resizing any caller `Vec`),
//!   keeping parameter hoisting active across callers and helpers such as LZ4.
//! - Partitions each non-escaping local `Vec<T>` (`v = Vec::new()`) into its mutating
//!   setup region and its forward-closed post-growth frozen region `F(v)`, latching
//!   `T* __restrict bl_lvp_N` and `bl_lvn_N` once on entry to `F(v)`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use super::int_range::NarrowIntWidth;
use super::vec_hoist_stores::store_may_replace_handle;
use super::CBackend;
use crate::codegen::ir::{
    FloatSize, IntSize, LocalId, MirFunction, MirModule, MirRValue, MirStmtKind, MirTerminator,
    MirType, MirValue,
};

/// Calls a hoisting function may make: maths routines that touch no vector.
const PURE_CALLS: &[&str] = &[
    "sqrt", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "exp", "exp2", "log", "log2",
    "log10", "pow", "fabs", "floor", "ceil", "round", "trunc", "fmin", "fmax", "fmod", "hypot",
    "cbrt", "abs", "fma", "fmaf", "fmal",
];

/// Element writes and length reads: calls that never resize a vector.
const VEC_ELEMENT_CALLS: &[&str] = &["build_hvec_len"];

/// Stdio / string / clock helpers that never resize or mutate any `Vec`.
const IO_AND_CLOCK_CALLS: &[&str] = &[
    "println",
    "print",
    "eprintln",
    "eprint",
    "String_new",
    "String_from",
    "build_string_new",
    "build_string_from_int",
    "build_string_from_float",
    "build_string_from_bool",
    "build_string_concat",
    "build_string_len",
    "build_clock_ns",
    "clock_ns",
    "now_ns",
];

fn is_pure_call(name: &str) -> bool {
    PURE_CALLS.contains(&name) || name.starts_with("build_det_") || name.starts_with("intrinsic_")
}

fn is_allowed_call(name: &str, non_resizing: &HashSet<String>) -> bool {
    is_pure_call(name)
        || VEC_ELEMENT_CALLS.contains(&name)
        || name.starts_with("build_hvec_get_")
        || name.starts_with("build_hvec_set_")
        || non_resizing.contains(name)
}

fn is_new_vec_call(name: &str) -> bool {
    name == "Vec_new" || name.starts_with("build_hvec_new_")
}

/// User functions that cannot resize or replace any vector handle (`-O 0..1` contract).
pub(super) fn vector_free_functions(
    module: &MirModule,
    plain_structs: &HashSet<String>,
) -> HashSet<String> {
    let mut non_resizing: HashSet<String> = module
        .functions
        .iter()
        .filter(|f| {
            let Some(blocks) = &f.blocks else {
                return false;
            };
            blocks.iter().all(|b| {
                b.stmts.iter().all(|st| {
                    !matches!(st.kind, MirStmtKind::GlobalStore { .. })
                        && !store_may_replace_handle(&st.kind, f, plain_structs)
                        && match &st.kind {
                            MirStmtKind::Assign { dest, .. } => !f
                                .locals
                                .get(dest.0 as usize)
                                .is_some_and(|l| l.is_param && vec_param_kind(&l.ty).is_some()),
                            _ => true,
                        }
                })
            })
        })
        .map(|f| f.name.to_string())
        .collect();
    loop {
        let before = non_resizing.len();
        let snapshot = non_resizing.clone();
        non_resizing.retain(|name| {
            let mut found = false;
            module
                .functions
                .iter()
                .filter(|f| f.blocks.is_some() && f.name.as_ref() == name)
                .all(|f| {
                    found = true;
                    f.blocks.iter().flatten().all(|b| match &b.terminator {
                        Some(MirTerminator::Call { func, .. }) => CBackend::callee_name(func)
                            .is_some_and(|n| is_allowed_call(n, &snapshot)),
                        _ => true,
                    })
                })
                && found
        });
        if non_resizing.len() == before {
            return non_resizing;
        }
    }
}

/// Collect locals in `func` that strictly originate from a fresh `Vec_new` / `build_hvec_new_*`
/// allocation (never a parameter or loaded from memory).
fn collect_fresh_local_vec_roots(func: &MirFunction) -> HashMap<LocalId, LocalId> {
    let mut root_of: HashMap<LocalId, LocalId> = HashMap::new();
    let mut poisoned: HashSet<LocalId> = HashSet::new();
    let Some(blocks) = &func.blocks else {
        return root_of;
    };
    let is_vec_or_ptr = |id: LocalId| -> bool {
        func.locals
            .get(id.0 as usize)
            .is_some_and(|l| !l.is_param && vec_param_kind(&l.ty).is_some())
    };
    let mut fresh_defs: HashSet<LocalId> = HashSet::new();
    for b in blocks {
        if let Some(MirTerminator::Call {
            func: callee,
            dest: Some(d),
            ..
        }) = &b.terminator
        {
            if CBackend::callee_name(callee).is_some_and(is_new_vec_call) && is_vec_or_ptr(*d) {
                fresh_defs.insert(*d);
                root_of.insert(*d, *d);
            } else if is_vec_or_ptr(*d) {
                poisoned.insert(*d);
            }
        }
    }
    let mut copies: Vec<(LocalId, LocalId)> = Vec::new();
    for b in blocks {
        for st in &b.stmts {
            if let MirStmtKind::Assign { dest, value } = &st.kind {
                if !is_vec_or_ptr(*dest) {
                    continue;
                }
                if fresh_defs.contains(dest) {
                    poisoned.insert(*dest);
                    continue;
                }
                let src_opt = match value {
                    MirRValue::Use(MirValue::Local(s)) => Some(*s),
                    MirRValue::Ref { place, .. } | MirRValue::AddressOf { place, .. }
                        if place.projections.is_empty() =>
                    {
                        Some(place.local)
                    }
                    MirRValue::Deref {
                        ptr: MirValue::Local(s),
                        ..
                    } => Some(*s),
                    _ => None,
                };
                match src_opt {
                    Some(s) if s != *dest && is_vec_or_ptr(s) => {
                        copies.push((*dest, s));
                    }
                    _ => {
                        poisoned.insert(*dest);
                    }
                }
            }
        }
    }
    // Single-source propagation: if `dest` is assigned solely from a `fresh_defs` temporary `tmp`
    // (such as `v = _tmp` right after `_tmp = Vec_new()`), promote `dest` as its own canonical root
    // when `dest` is the user `MirType::Vec` local and unify `_tmp` into `dest`'s root class so
    // `new_dests`, `vec_max_lens`, and `vec_narrow_widths` share the exact same canonical root.
    let mut assign_count: HashMap<LocalId, usize> = HashMap::new();
    let mut src_use_count: HashMap<LocalId, usize> = HashMap::new();
    for &(d, s) in &copies {
        *assign_count.entry(d).or_insert(0) += 1;
        *src_use_count.entry(s).or_insert(0) += 1;
    }
    for &(d, s) in &copies {
        if assign_count.get(&d) == Some(&1)
            && !poisoned.contains(&d)
            && !poisoned.contains(&s)
            && fresh_defs.contains(&s)
            && matches!(
                func.locals.get(d.0 as usize).map(|l| &l.ty),
                Some(MirType::Vec(_))
            )
        {
            root_of.insert(d, d);
            if src_use_count.get(&s) == Some(&1) {
                root_of.insert(s, d);
            }
        }
    }
    loop {
        let mut changed = false;
        for &(d, s) in &copies {
            if poisoned.contains(&d) || root_of.get(&d) == Some(&d) {
                continue;
            }
            if poisoned.contains(&s) {
                poisoned.insert(d);
                root_of.remove(&d);
                changed = true;
                continue;
            }
            if let Some(&r) = root_of.get(&s) {
                match root_of.get(&d) {
                    None => {
                        root_of.insert(d, r);
                        changed = true;
                    }
                    Some(&old) if old != r => {
                        poisoned.insert(d);
                        root_of.remove(&d);
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        if !changed {
            break;
        }
    }
    for &(d, s) in &copies {
        if root_of.get(&d) != Some(&d) && !root_of.contains_key(&s) {
            poisoned.insert(d);
        }
    }
    for p in poisoned {
        root_of.remove(&p);
    }
    root_of
}

/// User functions that cannot resize or replace any CALLER vector (`-O 2..3`).
/// Allows pure math, stdio/formatting, and allocating/pushing strictly fresh local `Vec`s.
pub(super) fn param_non_resizing_functions(
    module: &MirModule,
    plain_structs: &HashSet<String>,
) -> HashSet<String> {
    let fresh_map: HashMap<String, HashMap<LocalId, LocalId>> = module
        .functions
        .iter()
        .filter(|f| f.blocks.is_some())
        .map(|f| (f.name.to_string(), collect_fresh_local_vec_roots(f)))
        .collect();

    let mut non_resizing: HashSet<String> = module
        .functions
        .iter()
        .filter(|f| {
            let Some(blocks) = &f.blocks else {
                return false;
            };
            blocks.iter().all(|b| {
                b.stmts.iter().all(|st| {
                    !matches!(st.kind, MirStmtKind::GlobalStore { .. })
                        && !store_may_replace_handle(&st.kind, f, plain_structs)
                        && match &st.kind {
                            MirStmtKind::Assign { dest, .. } => !f
                                .locals
                                .get(dest.0 as usize)
                                .is_some_and(|l| l.is_param && vec_param_kind(&l.ty).is_some()),
                            _ => true,
                        }
                })
            })
        })
        .map(|f| f.name.to_string())
        .collect();

    loop {
        let before = non_resizing.len();
        let snapshot = non_resizing.clone();
        non_resizing.retain(|name| {
            let fresh = fresh_map.get(name);
            let mut found = false;
            module
                .functions
                .iter()
                .filter(|f| f.blocks.is_some() && f.name.as_ref() == name)
                .all(|f| {
                    found = true;
                    f.blocks.iter().flatten().all(|b| match &b.terminator {
                        Some(MirTerminator::Call {
                            func: callee,
                            args,
                            dest,
                            ..
                        }) => {
                            let Some(cn) = CBackend::callee_name(callee) else {
                                return false;
                            };
                            if is_allowed_call(cn, &snapshot) || IO_AND_CLOCK_CALLS.contains(&cn) {
                                return true;
                            }
                            if is_new_vec_call(cn) {
                                return dest.is_none_or(|d| {
                                    !f.locals.get(d.0 as usize).is_some_and(|l| {
                                        l.is_param && vec_param_kind(&l.ty).is_some()
                                    })
                                });
                            }
                            if cn.starts_with("build_hvec_push_") {
                                return matches!(
                                    args.first(),
                                    Some(MirValue::Local(vid))
                                        if fresh.is_some_and(|m| m.contains_key(vid))
                                );
                            }
                            false
                        }
                        _ => true,
                    })
                })
                && found
        });
        if non_resizing.len() == before {
            return non_resizing;
        }
    }
}

/// Hoisted post-growth plan for a fresh local `Vec<T>` (`-O 2..3`).
#[derive(Debug, Clone)]
pub(super) struct LocalVecPlan {
    pub(super) root: LocalId,
    pub(super) elem: MirType,
    /// Block IDs in the forward-closed post-growth frozen region `F(root)`.
    pub(super) frozen_blocks: BTreeSet<u32>,
    /// Entry frontier block IDs `e in F(root)` that have at least one CFG predecessor outside `F(root)`.
    pub(super) entry_blocks: BTreeSet<u32>,
    /// True when no user function call inside `F(root)` receives `root` (or an alias of `root`),
    /// proving `T* __restrict` alias-free even after LTO inlining.
    pub(super) is_restrict: bool,
    /// Static stack SRA capacity (`Some(cap)`) when `root` is strictly non-escaping and its
    /// maximum element count across the whole function is bounded by `1 <= cap <= 32768`.
    pub(super) sra_cap: Option<usize>,
    /// Optional range-proven narrow integer storage type (`uint8_t`/`int16_t`/etc.) when
    /// `sra_cap` exceeds L1D cache threshold (`>= 32 KB` in `i64`) and all stored elements fit.
    pub(super) storage_width: Option<NarrowIntWidth>,
}

/// The hoisting plan of one function.
#[derive(Debug, Default, Clone)]
pub(super) struct VecHoist {
    /// Vector local -> the parameter it was loaded from.
    pub(super) alias: HashMap<LocalId, LocalId>,
    /// Hoisted parameter -> its element type.
    pub(super) elems: HashMap<LocalId, MirType>,
    /// Parameters safe to qualify as typed `CT* __restrict const bl_vtp_N` at `-O 2..3`.
    pub(super) restrict_params: HashSet<LocalId>,
    /// Vector local -> the fresh local `Vec` root it aliases (`-O 2..3`).
    pub(super) local_alias: HashMap<LocalId, LocalId>,
    /// Fresh `build_hvec_new_*` destination local -> SRA `root` (`-O 3`).
    pub(super) sra_new_locals: HashMap<LocalId, LocalId>,
    /// Fresh local `Vec` root -> its post-growth frozen-region plan (`-O 2..3`, deterministic order).
    pub(super) locals: BTreeMap<u32, LocalVecPlan>,
}

/// For a vector parameter: (passed by pointer, element type).
pub(super) fn vec_param_kind(ty: &MirType) -> Option<(bool, &MirType)> {
    match ty {
        MirType::Vec(elem) => Some((false, elem)),
        MirType::Ptr(inner) => match &**inner {
            MirType::Vec(elem) => Some((true, elem)),
            _ => None,
        },
        _ => None,
    }
}

/// Element types whose runtime getter and setter are `*(T*)build_vec_get(..)`
/// with `T` the C type of the element, so a typed access at `i * elem_size`
/// reads and writes the same bytes.
pub(super) fn hoistable_elem(elem: &MirType) -> bool {
    match elem {
        MirType::Float(FloatSize::F64) => true,
        MirType::Int(..) => true,
        MirType::Struct(_) => true,
        _ => false,
    }
}

impl VecHoist {
    /// Plan `func` at `-O 0..1` (preserves exact legacy contract for integration tests).
    pub(super) fn plan(
        func: &MirFunction,
        vector_free: &HashSet<String>,
        plain_structs: &HashSet<String>,
    ) -> Option<VecHoist> {
        let empty_max = HashMap::new();
        let empty_nw = HashMap::new();
        Self::plan_with_opt(
            func,
            vector_free,
            vector_free,
            plain_structs,
            1,
            false,
            &empty_max,
            &empty_nw,
        )
    }

    /// Plan `func` with optimization level `opt_level`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plan_with_opt(
        func: &MirFunction,
        vector_free: &HashSet<String>,
        param_non_resizing: &HashSet<String>,
        plain_structs: &HashSet<String>,
        opt_level: u8,
        has_any_drops: bool,
        vec_max_lens: &HashMap<LocalId, usize>,
        vec_narrow_widths: &HashMap<LocalId, NarrowIntWidth>,
    ) -> Option<VecHoist> {
        let blocks = func.blocks.as_ref()?;
        if blocks.is_empty() {
            return None;
        }
        let ty_of = |id: LocalId| func.locals.get(id.0 as usize).map(|l| &l.ty);
        let is_vec_param = |id: LocalId| {
            func.locals
                .get(id.0 as usize)
                .is_some_and(|l| l.is_param && vec_param_kind(&l.ty).is_some())
        };
        let hoists = |id: LocalId| {
            func.locals.get(id.0 as usize).is_some_and(|l| {
                l.is_param && vec_param_kind(&l.ty).is_some_and(|(_, e)| hoistable_elem(e))
            })
        };

        let fresh_roots = if opt_level >= 2 {
            collect_fresh_local_vec_roots(func)
        } else {
            HashMap::new()
        };

        let mut can_hoist_params = true;
        let mut alias: HashMap<LocalId, LocalId> = HashMap::new();
        let mut poisoned: HashSet<LocalId> = HashSet::new();
        let mut copies: Vec<(LocalId, LocalId)> = Vec::new();

        for block in blocks {
            for stmt in &block.stmts {
                if store_may_replace_handle(&stmt.kind, func, plain_structs) {
                    return None;
                }
                if let MirStmtKind::Assign { dest, value } = &stmt.kind {
                    if is_vec_param(*dest) {
                        can_hoist_params = false;
                        if opt_level < 2 {
                            return None;
                        }
                    }
                    if !matches!(ty_of(*dest), Some(MirType::Vec(_))) {
                        continue;
                    }
                    match value {
                        MirRValue::Deref {
                            ptr: MirValue::Local(p),
                            ..
                        } if matches!(ty_of(*p), Some(MirType::Ptr(_))) && hoists(*p) => {
                            if alias.insert(*dest, *p).is_some_and(|old| old != *p) {
                                poisoned.insert(*dest);
                            }
                        }
                        MirRValue::Use(MirValue::Local(p))
                            if matches!(ty_of(*p), Some(MirType::Vec(_))) =>
                        {
                            if hoists(*p) {
                                if alias.insert(*dest, *p).is_some_and(|old| old != *p) {
                                    poisoned.insert(*dest);
                                }
                            } else {
                                copies.push((*dest, *p));
                            }
                        }
                        _ => {
                            poisoned.insert(*dest);
                        }
                    }
                }
            }
            if let Some(MirTerminator::Call {
                func: callee,
                args,
                dest,
                ..
            }) = &block.terminator
            {
                let Some(name) = CBackend::callee_name(callee) else {
                    can_hoist_params = false;
                    if opt_level < 2 {
                        return None;
                    }
                    continue;
                };
                if opt_level < 2 {
                    if !is_allowed_call(name, vector_free) {
                        return None;
                    }
                    if let Some(d) = dest {
                        if is_vec_param(*d) || matches!(ty_of(*d), Some(MirType::Vec(_))) {
                            return None;
                        }
                    }
                } else {
                    let ok_for_params = is_allowed_call(name, param_non_resizing)
                        || IO_AND_CLOCK_CALLS.contains(&name)
                        || (is_new_vec_call(name) && dest.is_none_or(|d| !is_vec_param(d)))
                        || (name.starts_with("build_hvec_push_")
                            && matches!(
                                args.first(),
                                Some(MirValue::Local(vid)) if fresh_roots.contains_key(vid)
                            ));
                    if !ok_for_params {
                        can_hoist_params = false;
                    }
                    if let Some(d) = dest {
                        if is_vec_param(*d) {
                            can_hoist_params = false;
                        } else if matches!(ty_of(*d), Some(MirType::Vec(_)))
                            && !is_new_vec_call(name)
                        {
                            poisoned.insert(*d);
                        }
                    }
                }
            }
        }

        if can_hoist_params {
            // Also allow direct parameter `Vec<T>` by-value reads/writes (`alias.insert(p, p)` when used directly).
            for local in &func.locals {
                if local.is_param
                    && matches!(local.ty, MirType::Vec(_))
                    && hoists(local.id)
                    && !poisoned.contains(&local.id)
                {
                    alias.entry(local.id).or_insert(local.id);
                }
            }
            loop {
                let mut changed = false;
                for &(dest, src) in &copies {
                    if poisoned.contains(&dest) {
                        continue;
                    }
                    if poisoned.contains(&src) {
                        poisoned.insert(dest);
                        alias.remove(&dest);
                        changed = true;
                        continue;
                    }
                    if let Some(&root) = alias.get(&src) {
                        match alias.get(&dest) {
                            None => {
                                alias.insert(dest, root);
                                changed = true;
                            }
                            Some(&old) if old != root => {
                                poisoned.insert(dest);
                                alias.remove(&dest);
                                changed = true;
                            }
                            _ => {}
                        }
                    }
                }
                if !changed {
                    break;
                }
            }
            for &(dest, src) in &copies {
                if !alias.contains_key(&src) {
                    poisoned.insert(dest);
                }
            }
            for id in &poisoned {
                alias.remove(id);
            }
            // Only keep `alias.insert(p, p)` if `p` is actually accessed or copied.
            let mut referenced_params: HashSet<LocalId> = HashSet::new();
            for b in blocks {
                for st in &b.stmts {
                    match &st.kind {
                        MirStmtKind::Assign {
                            value:
                                MirRValue::IndexAccess {
                                    base: MirValue::Local(v),
                                    ..
                                },
                            ..
                        }
                        | MirStmtKind::IndexStore {
                            base: MirValue::Local(v),
                            ..
                        } => {
                            if let Some(&p) = alias.get(v) {
                                referenced_params.insert(p);
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(MirTerminator::Call {
                    func: callee, args, ..
                }) = &b.terminator
                {
                    if let Some(cn) = CBackend::callee_name(callee) {
                        if cn.starts_with("build_hvec_get_")
                            || cn.starts_with("build_hvec_set_")
                            || cn == "build_hvec_len"
                        {
                            if let Some(MirValue::Local(v)) = args.first() {
                                if let Some(&p) = alias.get(v) {
                                    referenced_params.insert(p);
                                }
                            }
                        }
                    }
                }
            }
            alias.retain(|_, p| referenced_params.contains(p));
        } else {
            alias.clear();
        }

        let elems: HashMap<LocalId, MirType> = alias
            .values()
            .filter_map(|p| {
                let l = func.locals.get(p.0 as usize)?;
                Some((*p, vec_param_kind(&l.ty)?.1.clone()))
            })
            .collect();

        // Determine which hoisted parameters are safe to mark `CT* __restrict const` at `-O 2..3`.
        let mut restrict_params = HashSet::new();
        if opt_level >= 2 && !elems.is_empty() {
            // Check which hoisted parameters have element stores in `func`.
            let mut written_params: HashSet<LocalId> = HashSet::new();
            for b in blocks {
                for st in &b.stmts {
                    if let MirStmtKind::IndexStore {
                        base: MirValue::Local(v),
                        ..
                    } = &st.kind
                    {
                        if let Some(&p) = alias.get(v) {
                            written_params.insert(p);
                        }
                    }
                }
                if let Some(MirTerminator::Call {
                    func: callee, args, ..
                }) = &b.terminator
                {
                    if CBackend::callee_name(callee)
                        .is_some_and(|cn| cn.starts_with("build_hvec_set_"))
                    {
                        if let Some(MirValue::Local(v)) = args.first() {
                            if let Some(&p) = alias.get(v) {
                                written_params.insert(p);
                            }
                        }
                    }
                }
            }
            for &p in elems.keys() {
                // ISO C11 6.7.3.1p4: every written hoisted parameter (`&mut Vec<T>` or owned `Vec<T>`)
                // is borrow-disjoint from all other parameters; any read-only `&Vec<T>` parameter
                // designates an object unmodified during `func` (since `can_hoist_params` excludes
                // external mutating calls), so `__restrict` is strictly well-defined even if a caller
                // passes `f(&mut out, &v, &v)`.
                let _ = &written_params;
                restrict_params.insert(p);
            }
        }

        // Plan post-growth local `Vec`s at `-O 2..3`.
        let mut local_alias: HashMap<LocalId, LocalId> = HashMap::new();
        let mut sra_new_locals: HashMap<LocalId, LocalId> = HashMap::new();
        let mut local_plans: BTreeMap<u32, LocalVecPlan> = BTreeMap::new();
        if opt_level >= 2 && !fresh_roots.is_empty() {
            Self::plan_post_growth_locals(
                func,
                blocks,
                &fresh_roots,
                param_non_resizing,
                opt_level,
                has_any_drops,
                vec_max_lens,
                vec_narrow_widths,
                &mut local_alias,
                &mut sra_new_locals,
                &mut local_plans,
            );
        }

        if alias.is_empty() && local_plans.is_empty() {
            None
        } else {
            Some(VecHoist {
                alias,
                elems,
                restrict_params,
                local_alias,
                sra_new_locals,
                locals: local_plans,
            })
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_post_growth_locals(
        func: &MirFunction,
        blocks: &[crate::codegen::ir::MirBlock],
        fresh_roots: &HashMap<LocalId, LocalId>,
        param_non_resizing: &HashSet<String>,
        opt_level: u8,
        has_any_drops: bool,
        vec_max_lens: &HashMap<LocalId, usize>,
        vec_narrow_widths: &HashMap<LocalId, NarrowIntWidth>,
        local_alias_out: &mut HashMap<LocalId, LocalId>,
        sra_new_locals_out: &mut HashMap<LocalId, LocalId>,
        local_plans_out: &mut BTreeMap<u32, LocalVecPlan>,
    ) {
        let n = blocks.len();
        let block_index: HashMap<u32, usize> = blocks
            .iter()
            .enumerate()
            .map(|(i, b)| (b.id.0, i))
            .collect();
        let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (bi, b) in blocks.iter().enumerate() {
            let mut add = |id: u32| {
                if let Some(&ti) = block_index.get(&id) {
                    if !succs[bi].contains(&ti) {
                        succs[bi].push(ti);
                        preds[ti].push(bi);
                    }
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

        // Check memory escapes (storing `v` or an alias into a struct/array/deref/global).
        let mut escaped_roots: HashSet<LocalId> = HashSet::new();
        let check_rval_escape = |rv: &MirRValue, escaped: &mut HashSet<LocalId>| {
            let mut mark = |val: &MirValue| {
                if let MirValue::Local(id) = val {
                    if let Some(&r) = fresh_roots.get(id) {
                        escaped.insert(r);
                    }
                }
            };
            match rv {
                MirRValue::Use(v) | MirRValue::Repeat { value: v, .. } => mark(v),
                MirRValue::Aggregate { operands, .. } => {
                    for o in operands {
                        mark(o);
                    }
                }
                _ => {}
            }
        };
        for b in blocks {
            for st in &b.stmts {
                match &st.kind {
                    MirStmtKind::DerefAssign { value, .. }
                    | MirStmtKind::FieldDerefAssign { value, .. }
                    | MirStmtKind::FieldAssign { value, .. }
                    | MirStmtKind::IndexStore { value, .. }
                    | MirStmtKind::GlobalStore { value, .. } => {
                        check_rval_escape(value, &mut escaped_roots);
                    }
                    MirStmtKind::Assign {
                        value: rv @ MirRValue::Aggregate { .. },
                        ..
                    } => {
                        check_rval_escape(rv, &mut escaped_roots);
                    }
                    _ => {}
                }
            }
        }

        // Collect unique candidate roots in deterministic `LocalId` order.
        let mut candidate_roots: BTreeSet<u32> = BTreeSet::new();
        for &r in fresh_roots.values() {
            if !escaped_roots.contains(&r) {
                if let Some(MirType::Vec(elem)) = func.locals.get(r.0 as usize).map(|l| &l.ty) {
                    if hoistable_elem(elem) {
                        candidate_roots.insert(r.0);
                    }
                }
            }
        }

        let mut total_sra_bytes: usize = 0;

        for root_u32 in candidate_roots {
            let root = LocalId(root_u32);
            let Some(MirType::Vec(elem)) = func.locals.get(root.0 as usize).map(|l| l.ty.clone())
            else {
                continue;
            };

            // Locate unique definition block `def_blk` of `root` and verify no other writes to `root`.
            let mut def_blks: Vec<usize> = Vec::new();
            for (bi, b) in blocks.iter().enumerate() {
                for st in &b.stmts {
                    if let MirStmtKind::Assign { dest, .. } = &st.kind {
                        if *dest == root {
                            def_blks.push(bi);
                        }
                    }
                }
                if let Some(MirTerminator::Call { dest: Some(d), .. }) = &b.terminator {
                    if *d == root {
                        def_blks.push(bi);
                    }
                }
            }
            if def_blks.len() != 1 {
                continue;
            }
            let def_blk = def_blks[0];

            // Scan calls involving `root` (or any alias of `root`) to collect `push_blocks`
            // and reject if any unknown / resizing call touches `root`.
            let mut push_blocks: Vec<usize> = Vec::new();
            let mut user_call_blocks: HashSet<usize> = HashSet::new();
            let mut bad_call = false;
            for (bi, b) in blocks.iter().enumerate() {
                if let Some(MirTerminator::Call {
                    func: callee, args, ..
                }) = &b.terminator
                {
                    let touches_root = args.iter().any(
                        |a| matches!(a, MirValue::Local(id) if fresh_roots.get(id) == Some(&root)),
                    );
                    if !touches_root {
                        continue;
                    }
                    let Some(cn) = CBackend::callee_name(callee) else {
                        bad_call = true;
                        break;
                    };
                    if cn.starts_with("build_hvec_push_") {
                        push_blocks.push(bi);
                    } else if cn.starts_with("build_hvec_get_")
                        || cn.starts_with("build_hvec_set_")
                        || cn == "build_hvec_len"
                    {
                        // Direct element / length access.
                    } else if param_non_resizing.contains(cn) {
                        user_call_blocks.insert(bi);
                    } else {
                        bad_call = true;
                        break;
                    }
                }
            }
            if bad_call || push_blocks.is_empty() {
                continue;
            }

            // Compute `D(root)`: blocks reachable from `def_blk` (`bi != def_blk`) that are
            // strictly dominated by `def_blk` (unreachable from `0` without visiting `def_blk`).
            let mut reach_from_def: HashSet<usize> = HashSet::new();
            {
                let mut q = VecDeque::new();
                for &s in &succs[def_blk] {
                    if s != def_blk && reach_from_def.insert(s) {
                        q.push_back(s);
                    }
                }
                while let Some(u) = q.pop_front() {
                    for &v in &succs[u] {
                        if v != def_blk && reach_from_def.insert(v) {
                            q.push_back(v);
                        }
                    }
                }
            }
            let mut reach_without_def: HashSet<usize> = HashSet::new();
            if def_blk != 0 {
                let mut q = VecDeque::new();
                reach_without_def.insert(0);
                q.push_back(0);
                while let Some(u) = q.pop_front() {
                    for &v in &succs[u] {
                        if v != def_blk && reach_without_def.insert(v) {
                            q.push_back(v);
                        }
                    }
                }
            }

            // Compute `CanReachPush`: reverse BFS from `push_blocks`.
            let mut can_reach_push: HashSet<usize> = HashSet::new();
            {
                let mut q = VecDeque::new();
                for &pb in &push_blocks {
                    if can_reach_push.insert(pb) {
                        q.push_back(pb);
                    }
                }
                while let Some(u) = q.pop_front() {
                    for &p in &preds[u] {
                        if can_reach_push.insert(p) {
                            q.push_back(p);
                        }
                    }
                }
            }

            // Frozen region `F(root) = (reach_from_def \ reach_without_def) \ can_reach_push`.
            let frozen_idx: HashSet<usize> = reach_from_def
                .into_iter()
                .filter(|bi| !reach_without_def.contains(bi) && !can_reach_push.contains(bi))
                .collect();
            if frozen_idx.is_empty() {
                continue;
            }

            // Verify `F(root)` actually contains at least one direct element/len access on `root`.
            let has_frozen_access = frozen_idx.iter().any(|&bi| {
                let b = &blocks[bi];
                let stmt_hit = b.stmts.iter().any(|st| match &st.kind {
                    MirStmtKind::Assign {
                        value:
                            MirRValue::IndexAccess {
                                base: MirValue::Local(v),
                                ..
                            },
                        ..
                    }
                    | MirStmtKind::IndexStore {
                        base: MirValue::Local(v),
                        ..
                    } => fresh_roots.get(v) == Some(&root),
                    _ => false,
                });
                if stmt_hit {
                    return true;
                }
                if let Some(MirTerminator::Call {
                    func: callee, args, ..
                }) = &b.terminator
                {
                    if let Some(cn) = CBackend::callee_name(callee) {
                        if cn.starts_with("build_hvec_get_")
                            || cn.starts_with("build_hvec_set_")
                            || cn == "build_hvec_len"
                        {
                            return matches!(
                                args.first(),
                                Some(MirValue::Local(v)) if fresh_roots.get(v) == Some(&root)
                            );
                        }
                    }
                }
                false
            });
            if !has_frozen_access {
                continue;
            }

            // Entry frontier `E(root)`: blocks in `F(root)` with at least one CFG predecessor outside `F(root)`.
            let mut entry_blocks = BTreeSet::new();
            for &bi in &frozen_idx {
                if preds[bi].iter().any(|p| !frozen_idx.contains(p)) {
                    entry_blocks.insert(blocks[bi].id.0);
                }
            }
            if entry_blocks.is_empty() {
                continue;
            }

            let is_restrict = frozen_idx.iter().all(|bi| !user_call_blocks.contains(bi));
            let frozen_blocks: BTreeSet<u32> =
                frozen_idx.iter().map(|&bi| blocks[bi].id.0).collect();

            // Check Stack SRA + range-proven element width narrowing (`-O 3`).
            let mut sra_cap: Option<usize> = None;
            let mut storage_width: Option<NarrowIntWidth> = None;
            let scalar_bytes: Option<usize> = match elem.as_ref() {
                MirType::Int(IntSize::I64 | IntSize::ISize, _) | MirType::Float(FloatSize::F64) => {
                    Some(8)
                }
                MirType::Int(IntSize::I32, _) | MirType::Float(FloatSize::F32) => Some(4),
                _ => None,
            };
            if opt_level >= 3
                && !has_any_drops
                && user_call_blocks.is_empty()
                && scalar_bytes.is_some()
            {
                if let Some(&cap) = vec_max_lens
                    .get(&root)
                    .filter(|&&c| (1..=32768).contains(&c))
                {
                    let is_alias = |id: &LocalId| fresh_roots.get(id) == Some(&root);
                    let mut sra_safe = true;
                    let mut new_dests: Vec<LocalId> = Vec::new();
                    for b in blocks {
                        for st in &b.stmts {
                            match &st.kind {
                                MirStmtKind::Assign { dest, value } => {
                                    let val_touches = match value {
                                        MirRValue::Use(MirValue::Local(s)) => {
                                            is_alias(s) && !is_alias(dest)
                                        }
                                        MirRValue::Ref { place, .. }
                                        | MirRValue::AddressOf { place, .. } => {
                                            is_alias(&place.local)
                                                && (!place.projections.is_empty()
                                                    || !is_alias(dest))
                                        }
                                        MirRValue::Deref {
                                            ptr: MirValue::Local(p),
                                            ..
                                        } => is_alias(p) && !is_alias(dest),
                                        MirRValue::IndexAccess {
                                            base: MirValue::Local(_),
                                            index: MirValue::Local(ix),
                                            ..
                                        } => is_alias(ix),
                                        MirRValue::Len(place) | MirRValue::Discriminant(place) => {
                                            is_alias(&place.local)
                                        }
                                        MirRValue::BinaryOp { left, right, .. } => {
                                            matches!(left, MirValue::Local(l) if is_alias(l))
                                                || matches!(right, MirValue::Local(r) if is_alias(r))
                                        }
                                        MirRValue::UnaryOp {
                                            operand: MirValue::Local(o),
                                            ..
                                        }
                                        | MirRValue::Cast {
                                            value: MirValue::Local(o),
                                            ..
                                        }
                                        | MirRValue::FieldAccess {
                                            base: MirValue::Local(o),
                                            ..
                                        }
                                        | MirRValue::VariantField {
                                            base: MirValue::Local(o),
                                            ..
                                        } => is_alias(o),
                                        _ => false,
                                    };
                                    if val_touches {
                                        sra_safe = false;
                                        break;
                                    }
                                }
                                _ => {}
                            }
                        }
                        if !sra_safe {
                            break;
                        }
                        match &b.terminator {
                            Some(MirTerminator::Return(Some(MirValue::Local(v))))
                                if is_alias(v) =>
                            {
                                sra_safe = false;
                                break;
                            }
                            Some(MirTerminator::Drop { place, .. }) if is_alias(&place.local) => {
                                sra_safe = false;
                                break;
                            }
                            Some(MirTerminator::Call {
                                func: callee,
                                args,
                                dest,
                                ..
                            }) => {
                                let cn_opt = CBackend::callee_name(callee);
                                if let Some(d) = dest {
                                    if is_alias(d) {
                                        if cn_opt.is_some_and(is_new_vec_call) && args.is_empty() {
                                            new_dests.push(*d);
                                        } else {
                                            sra_safe = false;
                                            break;
                                        }
                                    }
                                }
                                for (ai, a) in args.iter().enumerate() {
                                    if matches!(a, MirValue::Local(id) if is_alias(id)) && ai > 0 {
                                        sra_safe = false;
                                        break;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if sra_safe && !new_dests.is_empty() {
                        let base_eb = scalar_bytes.unwrap_or(8);
                        // Narrow `Vec<i64>` element width when un-narrowed buffer is `>= 32 KB` (L1D threshold).
                        let cand_nw = if cap.saturating_mul(base_eb) >= 32768 {
                            vec_narrow_widths.get(&root).copied()
                        } else {
                            None
                        };
                        let eb = cand_nw.map_or(base_eb, |w| w.byte_size());
                        let arr_bytes = cap.saturating_mul(eb);
                        if total_sra_bytes.saturating_add(arr_bytes) <= 196_608 {
                            total_sra_bytes += arr_bytes;
                            sra_cap = Some(cap);
                            storage_width = cand_nw;
                            for nd in new_dests {
                                sra_new_locals_out.insert(nd, root);
                            }
                        }
                    }
                }
            }

            for (&vid, &r) in fresh_roots {
                if r == root
                    && matches!(
                        func.locals.get(vid.0 as usize).map(|l| &l.ty),
                        Some(MirType::Vec(_))
                    )
                {
                    local_alias_out.insert(vid, root);
                }
            }
            local_alias_out.insert(root, root);
            local_plans_out.insert(
                root.0,
                LocalVecPlan {
                    root,
                    elem: (*elem).clone(),
                    frozen_blocks,
                    entry_blocks,
                    is_restrict,
                    sra_cap,
                    storage_width,
                },
            );
        }
    }

    /// The parameter whose hoisted buffer serves `base`, when there is one.
    pub(super) fn param_for(&self, base: &MirValue) -> Option<LocalId> {
        match base {
            MirValue::Local(id) => self.alias.get(id).copied(),
            _ => None,
        }
    }

    /// The local `Vec` plan serving `base` in `block_id`, when `block_id` is in its frozen region
    /// (or anywhere in the function for stack-promoted SRA vectors).
    pub(super) fn local_for(&self, base: &MirValue, block_id: u32) -> Option<&LocalVecPlan> {
        let MirValue::Local(id) = base else {
            return None;
        };
        let root = self.local_alias.get(id)?;
        let lplan = self.locals.get(&root.0)?;
        (lplan.sra_cap.is_some() || lplan.frozen_blocks.contains(&block_id)).then_some(lplan)
    }

    /// The stack-promoted SRA local `Vec` plan serving `base` (for `build_hvec_push_*`).
    pub(super) fn sra_local_for(&self, base: &MirValue) -> Option<&LocalVecPlan> {
        let MirValue::Local(id) = base else {
            return None;
        };
        let root = self.local_alias.get(id)?;
        let lplan = self.locals.get(&root.0)?;
        lplan.sra_cap.is_some().then_some(lplan)
    }

    pub(super) fn params(&self) -> Vec<LocalId> {
        let mut ps: Vec<LocalId> = self.alias.values().copied().collect();
        ps.sort_by_key(|p| p.0);
        ps.dedup();
        ps
    }
}
