//! Emission for `vec_hoist.rs`: hoisted declarations at function entry,
//! post-growth local `Vec` latches on frozen-region entry blocks, and
//! typed `__restrict` array reads/writes.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::aggregates::StructFields;
use super::vec_hoist::{hoistable_elem, vec_param_kind, VecHoist};
use super::CBackend;
use crate::codegen::ir::{
    AggregateKind, LocalId, MirBlock, MirFunction, MirLocal, MirRValue, MirStmtKind, MirTerminator,
    MirType, MirValue,
};

/// Function-local C emission plan for hoisted-Vec struct read-modify-write field elision
/// and dead hoisted-Vec handle-reload elimination (`-O 2..3`).
#[derive(Debug, Default)]
pub(super) struct HoistEmitOptPlan {
    /// `(block_id, stmt_idx)` -> modified `(field_name, value)` pairs for an elided
    /// hoisted `MirStmtKind::IndexStore` on a `Vec<Struct>`.
    pub(super) stmt_rmw: HashMap<(u32, usize), Vec<(String, MirValue)>>,
    /// `block_id` -> modified `(field_name, value)` pairs for an elided
    /// hoisted `build_hvec_set_<Struct>` terminator call.
    pub(super) call_rmw: HashMap<u32, Vec<(String, MirValue)>>,
    /// `(block_id, stmt_idx)` statements that are completely dead after elision
    /// (single-use struct aggregates consumed only by an elided RMW store, and dead
    /// `(*vec_param)` handle loads whose aliases only feed hoisted Vec accesses).
    pub(super) skip_stmts: HashSet<(u32, usize)>,
}

fn is_pure_rmw_math_call(name: &str) -> bool {
    matches!(
        name,
        "sqrt"
            | "sqrtf"
            | "fma"
            | "fmaf"
            | "fmal"
            | "fabs"
            | "fabsf"
            | "sin"
            | "cos"
            | "tan"
            | "exp"
            | "exp2"
            | "log"
            | "log2"
            | "floor"
            | "ceil"
            | "round"
            | "fmin"
            | "fmax"
            | "cbrt"
            | "copysign"
            | "hypot"
            | "build_det_sqrt"
            | "build_det_sin"
            | "build_det_cos"
            | "build_det_exp"
            | "build_det_log"
    )
}

fn vec_key_for(val: &MirValue, bb_id: u32, hoist: &VecHoist) -> Option<(bool, u32)> {
    if let Some(p) = hoist.param_for(val) {
        return Some((true, p.0));
    }
    if let Some(lp) = hoist.local_for(val, bb_id) {
        if lp.storage_width.is_none() {
            return Some((false, lp.root.0));
        }
    }
    None
}

fn count_val_uses(v: &MirValue, counts: &mut HashMap<LocalId, usize>) {
    if let MirValue::Local(id) = v {
        *counts.entry(*id).or_insert(0) += 1;
    }
}

fn count_rval_uses(rv: &MirRValue, counts: &mut HashMap<LocalId, usize>) {
    match rv {
        MirRValue::Use(v)
        | MirRValue::UnaryOp { operand: v, .. }
        | MirRValue::Cast { value: v, .. } => {
            count_val_uses(v, counts);
        }
        MirRValue::BinaryOp { left, right, .. } => {
            count_val_uses(left, counts);
            count_val_uses(right, counts);
        }
        MirRValue::Aggregate { operands, .. } => {
            for o in operands {
                count_val_uses(o, counts);
            }
        }
        MirRValue::FieldAccess { base, .. } | MirRValue::VariantField { base, .. } => {
            count_val_uses(base, counts);
        }
        MirRValue::IndexAccess { base, index, .. } => {
            count_val_uses(base, counts);
            count_val_uses(index, counts);
        }
        MirRValue::Ref { place, .. }
        | MirRValue::AddressOf { place, .. }
        | MirRValue::Len(place)
        | MirRValue::Discriminant(place) => {
            *counts.entry(place.local).or_insert(0) += 1;
        }
        MirRValue::Deref { ptr, .. } => count_val_uses(ptr, counts),
        MirRValue::Repeat { value, .. } => count_val_uses(value, counts),
        MirRValue::TextureSample {
            texture,
            sampler,
            coords,
        } => {
            count_val_uses(texture, counts);
            count_val_uses(sampler, counts);
            count_val_uses(coords, counts);
        }
        MirRValue::AddressOfGlobal { .. } | MirRValue::NullaryOp(_, _) => {}
    }
}

fn collect_all_uses(blocks: &[MirBlock]) -> HashMap<LocalId, usize> {
    let mut counts = HashMap::new();
    for b in blocks {
        for st in &b.stmts {
            match &st.kind {
                MirStmtKind::Assign { value, .. } => count_rval_uses(value, &mut counts),
                MirStmtKind::DerefAssign { ptr, value } => {
                    *counts.entry(*ptr).or_insert(0) += 1;
                    count_rval_uses(value, &mut counts);
                }
                MirStmtKind::FieldAssign { base, value, .. } => {
                    *counts.entry(*base).or_insert(0) += 1;
                    count_rval_uses(value, &mut counts);
                }
                MirStmtKind::FieldDerefAssign { ptr, value, .. } => {
                    *counts.entry(*ptr).or_insert(0) += 1;
                    count_rval_uses(value, &mut counts);
                }
                MirStmtKind::IndexStore {
                    base, index, value, ..
                } => {
                    count_val_uses(base, &mut counts);
                    count_val_uses(index, &mut counts);
                    count_rval_uses(value, &mut counts);
                }
                MirStmtKind::GlobalStore { value, .. } => count_rval_uses(value, &mut counts),
                MirStmtKind::StorageLive(_)
                | MirStmtKind::StorageDead(_)
                | MirStmtKind::Nop
                | MirStmtKind::WorkgroupBarrier => {}
            }
        }
        if let Some(term) = &b.terminator {
            match term {
                MirTerminator::If { cond, .. } => count_val_uses(cond, &mut counts),
                MirTerminator::Switch { value, .. } => count_val_uses(value, &mut counts),
                MirTerminator::Call { func, args, .. } => {
                    count_val_uses(func, &mut counts);
                    for a in args {
                        count_val_uses(a, &mut counts);
                    }
                }
                MirTerminator::Return(Some(v)) => count_val_uses(v, &mut counts),
                MirTerminator::Drop { place, .. } => {
                    *counts.entry(place.local).or_insert(0) += 1;
                }
                MirTerminator::Assert { cond, .. } => count_val_uses(cond, &mut counts),
                _ => {}
            }
        }
    }
    counts
}

pub(super) fn compute_hoist_emit_opt_plan(
    func: &MirFunction,
    hoist: &VecHoist,
    safe_vec_stmts: &HashSet<(u32, usize)>,
    safe_vec_calls: &HashSet<u32>,
    struct_fields: &StructFields,
    opt_level: u8,
) -> HoistEmitOptPlan {
    let mut plan = HoistEmitOptPlan::default();
    if opt_level < 2 {
        return plan;
    }
    let Some(blocks) = func.blocks.as_ref() else {
        return plan;
    };
    if blocks.is_empty() {
        return plan;
    }

    // 1. Dead hoisted-Vec parameter alias reload elimination (`_7 = (*b)`).
    let mut param_alias_cands: HashSet<LocalId> = HashSet::new();
    for (&v, &p) in &hoist.alias {
        if v != p && !func.locals.get(v.0 as usize).is_some_and(|l| l.is_param) {
            param_alias_cands.insert(v);
        }
    }
    if !param_alias_cands.is_empty() {
        let mut live_handle: HashSet<LocalId> = HashSet::new();
        let mut copy_edges: Vec<(LocalId, LocalId)> = Vec::new();
        let mark_rval = |rv: &MirRValue, live: &mut HashSet<LocalId>| {
            let mut tmp = HashMap::new();
            count_rval_uses(rv, &mut tmp);
            for id in tmp.into_keys() {
                if param_alias_cands.contains(&id) {
                    live.insert(id);
                }
            }
        };
        for b in blocks {
            for st in &b.stmts {
                match &st.kind {
                    MirStmtKind::Assign { dest, value } => match value {
                        MirRValue::Use(MirValue::Local(s))
                            if param_alias_cands.contains(s)
                                && param_alias_cands.contains(dest) =>
                        {
                            copy_edges.push((*dest, *s));
                        }
                        MirRValue::IndexAccess {
                            base: MirValue::Local(base_id),
                            index,
                            elem_ty,
                        } if param_alias_cands.contains(base_id) => {
                            let ok = hoist
                                .alias
                                .get(base_id)
                                .and_then(|p| hoist.elems.get(p))
                                .is_some_and(|e| hoistable_elem(elem_ty) && e == elem_ty);
                            if !ok {
                                live_handle.insert(*base_id);
                            }
                            if let MirValue::Local(ix) = index {
                                if param_alias_cands.contains(ix) {
                                    live_handle.insert(*ix);
                                }
                            }
                        }
                        _ => mark_rval(value, &mut live_handle),
                    },
                    MirStmtKind::IndexStore {
                        base,
                        index,
                        elem_ty,
                        value,
                    } => {
                        if let MirValue::Local(base_id) = base {
                            if param_alias_cands.contains(base_id) {
                                let ok = hoist
                                    .alias
                                    .get(base_id)
                                    .and_then(|p| hoist.elems.get(p))
                                    .is_some_and(|e| hoistable_elem(elem_ty) && e == elem_ty);
                                if !ok {
                                    live_handle.insert(*base_id);
                                }
                            }
                        }
                        if let MirValue::Local(ix) = index {
                            if param_alias_cands.contains(ix) {
                                live_handle.insert(*ix);
                            }
                        }
                        mark_rval(value, &mut live_handle);
                    }
                    MirStmtKind::DerefAssign { ptr, value }
                    | MirStmtKind::FieldDerefAssign { ptr, value, .. } => {
                        if param_alias_cands.contains(ptr) {
                            live_handle.insert(*ptr);
                        }
                        mark_rval(value, &mut live_handle);
                    }
                    MirStmtKind::FieldAssign { base, value, .. } => {
                        if param_alias_cands.contains(base) {
                            live_handle.insert(*base);
                        }
                        mark_rval(value, &mut live_handle);
                    }
                    MirStmtKind::GlobalStore { value, .. } => mark_rval(value, &mut live_handle),
                    _ => {}
                }
            }
            if let Some(term) = &b.terminator {
                match term {
                    MirTerminator::Call {
                        func: callee, args, ..
                    } => {
                        let cn = CBackend::callee_name(callee);
                        let hoisted_arg0 = cn.is_some_and(|n| {
                            if n == "build_hvec_len" && args.len() == 1 {
                                true
                            } else if (n.starts_with("build_hvec_get_") && args.len() == 2)
                                || (n.starts_with("build_hvec_set_") && args.len() == 3)
                            {
                                let suffix = n
                                    .strip_prefix("build_hvec_get_")
                                    .or_else(|| n.strip_prefix("build_hvec_set_"))
                                    .unwrap_or("");
                                matches!(
                                    args.first(),
                                    Some(MirValue::Local(v))
                                        if hoist
                                            .alias
                                            .get(v)
                                            .and_then(|p| hoist.elems.get(p))
                                            .is_some_and(|e| {
                                                hoistable_elem(e)
                                                    && CBackend::hvec_elem_suffix(e) == suffix
                                            })
                                )
                            } else {
                                false
                            }
                        });
                        for (ai, a) in args.iter().enumerate() {
                            if ai == 0 && hoisted_arg0 {
                                continue;
                            }
                            if let MirValue::Local(id) = a {
                                if param_alias_cands.contains(id) {
                                    live_handle.insert(*id);
                                }
                            }
                        }
                    }
                    MirTerminator::If { cond, .. } | MirTerminator::Assert { cond, .. } => {
                        if let MirValue::Local(id) = cond {
                            if param_alias_cands.contains(id) {
                                live_handle.insert(*id);
                            }
                        }
                    }
                    MirTerminator::Switch { value, .. } | MirTerminator::Return(Some(value)) => {
                        if let MirValue::Local(id) = value {
                            if param_alias_cands.contains(id) {
                                live_handle.insert(*id);
                            }
                        }
                    }
                    MirTerminator::Drop { place, .. } => {
                        if param_alias_cands.contains(&place.local) {
                            live_handle.insert(place.local);
                        }
                    }
                    _ => {}
                }
            }
        }
        loop {
            let before = live_handle.len();
            for &(d, s) in &copy_edges {
                if live_handle.contains(&d) {
                    live_handle.insert(s);
                }
            }
            if live_handle.len() == before {
                break;
            }
        }
        for b in blocks {
            for (si, st) in b.stmts.iter().enumerate() {
                if let MirStmtKind::Assign { dest, value } = &st.kind {
                    if param_alias_cands.contains(dest) && !live_handle.contains(dest) {
                        let is_pure_handle_reload = matches!(
                            value,
                            MirRValue::Deref {
                                ptr: MirValue::Local(_),
                                ..
                            } | MirRValue::Use(MirValue::Local(_))
                        );
                        if is_pure_handle_reload {
                            plan.skip_stmts.insert((b.id.0, si));
                        }
                    }
                }
            }
        }
    }

    // 2. Sound Read-Modify-Write Struct Field Elision for hoisted `Vec<Struct>` stores.
    let has_struct_vec = hoist
        .elems
        .values()
        .chain(hoist.locals.values().map(|lp| &lp.elem))
        .any(|ty| matches!(ty, MirType::Struct(_)));
    if !has_struct_vec {
        return plan;
    }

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

    #[derive(Clone)]
    struct LoadedStruct {
        origin: LocalId,
        vec_key: (bool, u32),
        idx: LocalId,
        sname: String,
        clobbered: u128,
    }
    #[derive(Clone, Default)]
    struct RmwState {
        loaded: HashMap<LocalId, LoadedStruct>,
        field_of: HashMap<LocalId, (LocalId, usize)>,
        agg_of: HashMap<LocalId, (LocalId, (u32, usize), String, Vec<MirValue>)>,
    }
    impl RmwState {
        fn kill_local(&mut self, id: LocalId) {
            self.loaded.remove(&id);
            self.loaded.retain(|_, le| le.idx != id);
            self.field_of.remove(&id);
            self.agg_of.remove(&id);
            self.agg_of.retain(|_, (_, _, _, ops)| {
                !ops.iter()
                    .any(|o| matches!(o, MirValue::Local(x) if *x == id))
            });
        }
        fn clobber_vec(&mut self, vk: (bool, u32), mask: u128) {
            for le in self.loaded.values_mut() {
                if le.vec_key == vk {
                    le.clobbered |= mask;
                }
            }
        }
        fn clobber_all(&mut self) {
            for le in self.loaded.values_mut() {
                le.clobbered = !0u128;
            }
        }
    }

    let use_counts = collect_all_uses(blocks);
    let mut out_states: Vec<Option<RmwState>> = vec![None; blocks.len()];

    for (bi, b) in blocks.iter().enumerate() {
        let mut st = if bi > 0 && preds[bi].len() == 1 && preds[bi][0] < bi {
            let p = preds[bi][0];
            let inherits = match &blocks[p].terminator {
                Some(MirTerminator::Goto(t)) if t.0 == b.id.0 => true,
                Some(MirTerminator::Call {
                    func: callee,
                    target: Some(t),
                    ..
                }) if t.0 == b.id.0 => CBackend::callee_name(callee).is_some_and(|n| {
                    is_pure_rmw_math_call(n)
                        || n.starts_with("build_hvec_get_")
                        || n.starts_with("build_hvec_set_")
                        || n == "build_hvec_len"
                }),
                _ => false,
            };
            if inherits {
                out_states[p].clone().unwrap_or_default()
            } else {
                RmwState::default()
            }
        } else {
            RmwState::default()
        };

        let bb_id = b.id.0;
        let try_elide_store = |st: &mut RmwState,
                               base: &MirValue,
                               idx_val: &MirValue,
                               sname: &str,
                               agg_id: LocalId,
                               is_safe: bool|
         -> Option<(Vec<(String, MirValue)>, Option<(u32, usize)>)> {
            let vk = vec_key_for(base, bb_id, hoist);
            if let (Some(vk), MirValue::Local(idx), true) = (vk, idx_val, is_safe) {
                if let Some((agg_def_id, def_site, agg_sname, ops)) =
                    st.agg_of.get(&agg_id).cloned()
                {
                    if agg_sname == sname {
                        if let Some(fields) = struct_fields.get(sname) {
                            if !fields.is_empty()
                                && fields.len() <= 128
                                && fields.len() == ops.len()
                                && !fields.iter().any(|(_, t)| matches!(t, MirType::Array(..)))
                            {
                                // Identify matching loaded struct origin from field origins referenced in `ops`.
                                let mut matched: Option<(LocalId, u128)> = None;
                                for (fi, op) in ops.iter().enumerate() {
                                    if let MirValue::Local(oid) = op {
                                        if let Some(&(orig, f_idx)) = st.field_of.get(oid) {
                                            if f_idx == fi {
                                                if let Some(le) = st.loaded.values().find(|le| {
                                                    le.origin == orig
                                                        && le.vec_key == vk
                                                        && le.idx == *idx
                                                        && le.sname == sname
                                                }) {
                                                    matched = Some((orig, le.clobbered));
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                                if let Some((orig, clob)) = matched {
                                    let mut writes: Vec<(String, MirValue)> = Vec::new();
                                    let mut wmask: u128 = 0;
                                    for (fi, op) in ops.iter().enumerate() {
                                        let unchanged = matches!(
                                            op,
                                            MirValue::Local(oid)
                                                if st.field_of.get(oid) == Some(&(orig, fi))
                                        ) && ((clob & (1u128 << fi)) == 0);
                                        if !unchanged {
                                            writes.push((fields[fi].0.clone(), op.clone()));
                                            wmask |= 1u128 << fi;
                                        }
                                    }
                                    if writes.len() < ops.len() {
                                        st.clobber_vec(vk, wmask);
                                        let dead_site = if agg_def_id == agg_id
                                            && use_counts.get(&agg_id).copied().unwrap_or(0) == 1
                                        {
                                            Some(def_site)
                                        } else {
                                            None
                                        };
                                        return Some((writes, dead_site));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(vk) = vk {
                st.clobber_vec(vk, !0u128);
            } else {
                st.clobber_all();
            }
            None
        };

        for (si, stmt) in b.stmts.iter().enumerate() {
            match &stmt.kind {
                MirStmtKind::Assign { dest, value } => {
                    let copied_loaded = if let MirRValue::Use(MirValue::Local(s)) = value {
                        st.loaded.get(s).cloned()
                    } else {
                        None
                    };
                    let copied_field = if let MirRValue::Use(MirValue::Local(s)) = value {
                        st.field_of.get(s).copied()
                    } else {
                        None
                    };
                    let copied_agg = if let MirRValue::Use(MirValue::Local(s)) = value {
                        st.agg_of.get(s).cloned()
                    } else {
                        None
                    };
                    let extracted_field = if let MirRValue::FieldAccess {
                        base: MirValue::Local(b_id),
                        field_name,
                        ..
                    } = value
                    {
                        st.loaded.get(b_id).and_then(|le| {
                            struct_fields
                                .get(&le.sname)
                                .and_then(|fs| {
                                    fs.iter().position(|(n, _)| n == field_name.as_ref())
                                })
                                .map(|fi| (le.origin, fi))
                        })
                    } else {
                        None
                    };
                    let new_loaded = if let MirRValue::IndexAccess {
                        base,
                        index: MirValue::Local(idx),
                        elem_ty: MirType::Struct(sname),
                    } = value
                    {
                        vec_key_for(base, bb_id, hoist).and_then(|vk| {
                            struct_fields
                                .get(sname.as_ref())
                                .filter(|fs| {
                                    !fs.is_empty()
                                        && fs.len() <= 128
                                        && !fs.iter().any(|(_, t)| matches!(t, MirType::Array(..)))
                                })
                                .map(|_| LoadedStruct {
                                    origin: *dest,
                                    vec_key: vk,
                                    idx: *idx,
                                    sname: sname.to_string(),
                                    clobbered: 0,
                                })
                        })
                    } else {
                        None
                    };
                    let new_agg = if let MirRValue::Aggregate {
                        kind: AggregateKind::Struct(sname),
                        operands,
                    } = value
                    {
                        Some((*dest, (bb_id, si), sname.to_string(), operands.clone()))
                    } else {
                        None
                    };

                    st.kill_local(*dest);
                    if let Some(le) = new_loaded.or(copied_loaded) {
                        st.loaded.insert(*dest, le);
                    }
                    if let Some(fo) = extracted_field.or(copied_field) {
                        st.field_of.insert(*dest, fo);
                    }
                    if let Some(ag) = new_agg.or(copied_agg) {
                        st.agg_of.insert(*dest, ag);
                    }
                }
                MirStmtKind::IndexStore {
                    base,
                    index,
                    elem_ty,
                    value,
                } => {
                    if let (MirType::Struct(sname), MirRValue::Use(MirValue::Local(agg_id))) =
                        (elem_ty, value)
                    {
                        let is_safe = safe_vec_stmts.contains(&(bb_id, si));
                        if let Some((writes, dead_site)) =
                            try_elide_store(&mut st, base, index, sname, *agg_id, is_safe)
                        {
                            plan.stmt_rmw.insert((bb_id, si), writes);
                            if let Some(ds) = dead_site {
                                plan.skip_stmts.insert(ds);
                            }
                        }
                    } else if let Some(vk) = vec_key_for(base, bb_id, hoist) {
                        st.clobber_vec(vk, !0u128);
                    } else {
                        st.clobber_all();
                    }
                }
                MirStmtKind::FieldAssign { base, .. } => {
                    st.kill_local(*base);
                }
                MirStmtKind::DerefAssign { .. }
                | MirStmtKind::FieldDerefAssign { .. }
                | MirStmtKind::GlobalStore { .. } => {
                    st.clobber_all();
                }
                MirStmtKind::StorageLive(_)
                | MirStmtKind::StorageDead(_)
                | MirStmtKind::Nop
                | MirStmtKind::WorkgroupBarrier => {}
            }
        }

        if let Some(MirTerminator::Call {
            func: callee,
            args,
            dest,
            ..
        }) = &b.terminator
        {
            if let Some(d) = dest {
                st.kill_local(*d);
            }
            if let Some(cn) = CBackend::callee_name(callee) {
                if cn.starts_with("build_hvec_get_") && args.len() == 2 {
                    if let (Some(d), MirValue::Local(idx)) = (dest, &args[1]) {
                        if let Some(MirType::Struct(sname)) =
                            func.locals.get(d.0 as usize).map(|l| &l.ty)
                        {
                            if let Some(vk) = vec_key_for(&args[0], bb_id, hoist) {
                                if struct_fields.get(sname.as_ref()).is_some_and(|fs| {
                                    !fs.is_empty()
                                        && fs.len() <= 128
                                        && !fs.iter().any(|(_, t)| matches!(t, MirType::Array(..)))
                                }) {
                                    st.loaded.insert(
                                        *d,
                                        LoadedStruct {
                                            origin: *d,
                                            vec_key: vk,
                                            idx: *idx,
                                            sname: sname.to_string(),
                                            clobbered: 0,
                                        },
                                    );
                                }
                            }
                        }
                    }
                } else if cn.starts_with("build_hvec_set_") && args.len() == 3 {
                    if let (MirValue::Local(v), MirValue::Local(agg_id)) = (&args[0], &args[2]) {
                        if let Some(MirType::Vec(elem)) =
                            func.locals.get(v.0 as usize).map(|l| &l.ty)
                        {
                            if let MirType::Struct(sname) = elem.as_ref() {
                                let is_safe = safe_vec_calls.contains(&bb_id);
                                if let Some((writes, dead_site)) = try_elide_store(
                                    &mut st, &args[0], &args[1], sname, *agg_id, is_safe,
                                ) {
                                    plan.call_rmw.insert(bb_id, writes);
                                    if let Some(ds) = dead_site {
                                        plan.skip_stmts.insert(ds);
                                    }
                                }
                            } else if let Some(vk) = vec_key_for(&args[0], bb_id, hoist) {
                                st.clobber_vec(vk, !0u128);
                            } else {
                                st.clobber_all();
                            }
                        }
                    } else {
                        st.clobber_all();
                    }
                } else if !is_pure_rmw_math_call(cn) && cn != "build_hvec_len" {
                    st.clobber_all();
                }
            } else {
                st.clobber_all();
            }
        }
        out_states[bi] = Some(st);
    }

    plan
}

impl CBackend {
    /// Emit field-only stores for an elided Read-Modify-Write `Vec<Struct>` update (`-O 2..3`).
    pub(super) fn emit_rmw_struct_fields(
        &self,
        base: &MirValue,
        index_str: &str,
        writes: &[(String, MirValue)],
        locals: &[MirLocal],
    ) -> Option<String> {
        let hoist = self.current_vec_hoist.as_ref()?;
        let ptr_expr = if let Some(p) = hoist.param_for(base) {
            format!("bl_vtp_{id}[(size_t)({index_str})]", id = p.0)
        } else if let Some(lp) = hoist.local_for(base, self.current_block_id) {
            format!("bl_lvp_{id}[(size_t)({index_str})]", id = lp.root.0)
        } else {
            return None;
        };
        let mut out = String::new();
        if writes.is_empty() {
            out.push_str("(void)0;\n");
            return Some(out);
        }
        for (i, (fname, val)) in writes.iter().enumerate() {
            if i > 0 {
                for _ in 0..self.indent {
                    out.push_str("    ");
                }
            }
            let f = Self::escape_c_keyword(fname);
            let v = self.value_to_c(val, locals);
            writeln!(out, "{ptr_expr}.{f} = {v};").unwrap();
        }
        Some(out)
    }
    /// Declare the hoisted buffer, length, and typed pointer of every vector
    /// parameter and post-growth local vector in `plan`.
    pub(super) fn emit_vec_hoist_decls(&mut self, plan: &VecHoist, locals: &[MirLocal]) {
        for p in plan.params() {
            let Some(local) = locals.get(p.0 as usize) else {
                continue;
            };
            let name = self.local_name(p, locals);
            let Some((by_ptr, elem)) = vec_param_kind(&local.ty) else {
                continue;
            };
            let ct = self.type_to_c(elem);
            let inner = if by_ptr {
                format!("({name})->inner")
            } else {
                format!("{name}.inner")
            };
            self.write_indent();
            if self.current_self_rec_hoist.is_some() {
                writeln!(
                    self.output,
                    "char* __restrict const bl_vp_{id} = (char*)bl_vtp_{id};",
                    id = p.0
                )
                .unwrap();
            } else if self.opt_level >= 2 {
                let restrict_kw = if plan.restrict_params.contains(&p) {
                    "__restrict "
                } else {
                    ""
                };
                writeln!(
                    self.output,
                    "BuildVec* const bl_vv_{id} = {inner}; char* __restrict const bl_vp_{id} = (char*)bl_vv_{id}->ptr; {ct}* {restrict_kw}const bl_vtp_{id} = ({ct}*)bl_vp_{id}; const size_t bl_vn_{id} = bl_vv_{id}->elem_size == sizeof({ct}) ? bl_vv_{id}->len : 0;",
                    id = p.0
                )
                .unwrap();
            } else {
                writeln!(
                    self.output,
                    "BuildVec* const bl_vv_{id} = {inner}; char* __restrict const bl_vp_{id} = (char*)bl_vv_{id}->ptr; const size_t bl_vn_{id} = bl_vv_{id}->elem_size == sizeof({ct}) ? bl_vv_{id}->len : 0;",
                    id = p.0
                )
                .unwrap();
            }
        }
        for lplan in plan.locals.values() {
            let ct = self.type_to_c(&lplan.elem);
            let restrict_kw = if lplan.is_restrict { "__restrict " } else { "" };
            self.write_indent();
            if let Some(cap) = lplan.sra_cap {
                let sct = lplan.storage_width.map_or(ct.as_str(), |w| w.c_type());
                if cap <= 64 {
                    writeln!(
                        self.output,
                        "{sct} bl_lvp_{id}[{cap}] = {{0}}; size_t bl_lvn_{id} = 0;",
                        id = lplan.root.0
                    )
                    .unwrap();
                } else {
                    writeln!(
                        self.output,
                        "{sct} bl_lvp_{id}[{cap}]; size_t bl_lvn_{id} = 0;",
                        id = lplan.root.0
                    )
                    .unwrap();
                }
            } else {
                writeln!(
                    self.output,
                    "BuildVec* bl_lvv_{id} = NULL; {ct}* {restrict_kw}bl_lvp_{id} = NULL; size_t bl_lvn_{id} = 0;",
                    id = lplan.root.0
                )
                .unwrap();
            }
        }
    }

    /// Emit post-growth latch assignments at the start of frozen-region entry block `block_id`.
    pub(super) fn emit_block_entry_vec_latches(&mut self, block_id: u32, locals: &[MirLocal]) {
        let Some(plan) = self.current_vec_hoist.clone() else {
            return;
        };
        for lplan in plan.locals.values() {
            if lplan.sra_cap.is_some() || !lplan.entry_blocks.contains(&block_id) {
                continue;
            }
            let ct = self.type_to_c(&lplan.elem);
            let v_name = self.local_name(lplan.root, locals);
            self.write_indent();
            writeln!(
                self.output,
                "bl_lvv_{id} = ({v_name}).inner; bl_lvp_{id} = ({ct}*)bl_lvv_{id}->ptr; bl_lvn_{id} = bl_lvv_{id}->elem_size == sizeof({ct}) ? bl_lvv_{id}->len : 0;",
                id = lplan.root.0
            )
            .unwrap();
        }
    }

    /// A `build_hvec_new_<T>()` call for a stack-promoted SRA local `Vec` (`-O 3`).
    pub(super) fn hoisted_new_call(
        &self,
        func_str: &str,
        args: &[MirValue],
        dest: Option<LocalId>,
        locals: &[MirLocal],
    ) -> Option<String> {
        if self.opt_level < 3
            || !(func_str == "Vec_new" || func_str.starts_with("build_hvec_new_"))
            || !args.is_empty()
        {
            return None;
        }
        let d = dest?;
        let hoist = self.current_vec_hoist.as_ref()?;
        let &root = hoist.sra_new_locals.get(&d)?;
        let d_name = self.local_name(d, locals);
        Some(format!(
            "    {d_name} = (BuildVecHandle){{ NULL }}; bl_lvn_{id} = 0;\n",
            id = root.0
        ))
    }

    /// A `build_hvec_push_<T>(v, val)` call for a stack-promoted SRA local `Vec` (`-O 3`).
    pub(super) fn hoisted_push_call(
        &self,
        func_str: &str,
        args: &[MirValue],
        dest: Option<LocalId>,
        locals: &[MirLocal],
    ) -> Option<String> {
        let suffix = func_str.strip_prefix("build_hvec_push_")?;
        let non_void_dest = dest.is_some_and(|d| {
            !matches!(locals.get(d.0 as usize).map(|l| &l.ty), Some(MirType::Void))
        });
        if self.opt_level < 3 || non_void_dest || args.len() != 2 {
            return None;
        }
        let hoist = self.current_vec_hoist.as_ref()?;
        let lplan = hoist.sra_local_for(&args[0])?;
        if Self::hvec_elem_suffix(&lplan.elem) != suffix {
            return None;
        }
        let val_c = self.value_to_c(&args[1], locals);
        let id = lplan.root.0;
        if let Some(nw) = lplan.storage_width {
            let sct = nw.c_type();
            Some(format!(
                "    bl_lvp_{id}[bl_lvn_{id}++] = ({sct})({val_c});\n"
            ))
        } else {
            Some(format!("    bl_lvp_{id}[bl_lvn_{id}++] = {val_c};\n"))
        }
    }

    /// `v[i]` as a hoisted or proven-in-bounds read, or `None` to take the runtime path.
    pub(super) fn hoisted_vec_read(
        &self,
        base: &MirValue,
        index_str: &str,
        elem_ty: &MirType,
        locals: &[MirLocal],
    ) -> Option<String> {
        if let Some(p) = self
            .current_vec_hoist
            .as_ref()
            .and_then(|h| h.param_for(base))
        {
            if hoistable_elem(elem_ty) && self.hoisted_elem(p) == Some(elem_ty) {
                let ct = self.type_to_c(elem_ty);
                if self.current_vec_bounds_safe {
                    if self.opt_level >= 2 {
                        return Some(format!("(bl_vtp_{id}[(size_t)({index_str})])", id = p.0));
                    }
                    return Some(format!(
                        "((({ct}*)bl_vp_{id})[(size_t)({index_str})])",
                        id = p.0
                    ));
                }
                if self.current_self_rec_hoist.is_some() {
                    return Some(format!(
                        "(bl_vtp_{id}[bl_vchk_fast(bl_vn_{id}, (size_t)({index_str}))])",
                        id = p.0
                    ));
                }
                if self.opt_level >= 2 {
                    return Some(format!(
                        "(bl_vtp_{id}[bl_vchk(bl_vv_{id}, bl_vn_{id}, sizeof({ct}), (size_t)({index_str}))])",
                        id = p.0
                    ));
                }
                return Some(format!(
                    "(*({ct}*)bl_vat(bl_vv_{id}, bl_vp_{id}, bl_vn_{id}, sizeof({ct}), (size_t)({index_str})))",
                    id = p.0
                ));
            }
        }
        if let Some(lplan) = self
            .current_vec_hoist
            .as_ref()
            .and_then(|h| h.local_for(base, self.current_block_id))
        {
            if hoistable_elem(elem_ty) && &lplan.elem == elem_ty {
                let ct = self.type_to_c(elem_ty);
                let id = lplan.root.0;
                if self.current_vec_bounds_safe {
                    if lplan.storage_width.is_some() {
                        return Some(format!("(({ct})bl_lvp_{id}[(size_t)({index_str})])"));
                    }
                    return Some(format!("(bl_lvp_{id}[(size_t)({index_str})])"));
                }
                if lplan.sra_cap.is_some() {
                    if lplan.storage_width.is_some() {
                        return Some(format!(
                            "(({ct})bl_lvp_{id}[bl_idx_chk((long long)({index_str}), bl_lvn_{id})])"
                        ));
                    }
                    return Some(format!(
                        "(bl_lvp_{id}[bl_idx_chk((long long)({index_str}), bl_lvn_{id})])"
                    ));
                }
                if self.opt_level >= 2 {
                    return Some(format!(
                        "(bl_lvp_{id}[bl_vchk(bl_lvv_{id}, bl_lvn_{id}, sizeof({ct}), (size_t)({index_str}))])"
                    ));
                }
                return Some(format!(
                    "(*({ct}*)bl_vat(bl_lvv_{id}, (char*)bl_lvp_{id}, bl_lvn_{id}, sizeof({ct}), (size_t)({index_str})))"
                ));
            }
        }
        if self.current_vec_bounds_safe && hoistable_elem(elem_ty) {
            if let MirValue::Local(v) = base {
                if matches!(
                    locals.get(v.0 as usize).map(|l| &l.ty),
                    Some(MirType::Vec(_))
                ) {
                    let ct = self.type_to_c(elem_ty);
                    let v_name = self.local_name(*v, locals);
                    return Some(format!(
                        "((({ct}*)({v_name}).inner->ptr)[(size_t)({index_str})])"
                    ));
                }
            }
        }
        None
    }

    fn hoisted_elem(&self, p: LocalId) -> Option<&MirType> {
        self.current_vec_hoist.as_ref()?.elems.get(&p)
    }

    /// A `build_hvec_len(v)` call as a hoisted length read at `-O 2..3`, or `None`.
    pub(super) fn hoisted_len_call(
        &self,
        func_str: &str,
        args: &[MirValue],
        dest: Option<LocalId>,
        locals: &[MirLocal],
    ) -> Option<String> {
        if self.opt_level < 2 || func_str != "build_hvec_len" || args.len() != 1 {
            return None;
        }
        let d = dest?;
        let d_ty = &locals.get(d.0 as usize)?.ty;
        let d_ct = self.type_to_c(d_ty);
        let d_name = self.local_name(d, locals);
        let hoist = self.current_vec_hoist.as_ref()?;
        if let Some(p) = hoist.param_for(&args[0]) {
            return Some(format!("{d_name} = ({d_ct})bl_vn_{id};\n", id = p.0));
        }
        if let Some(lplan) = hoist.local_for(&args[0], self.current_block_id) {
            return Some(format!(
                "{d_name} = ({d_ct})bl_lvn_{id};\n",
                id = lplan.root.0
            ));
        }
        None
    }

    /// A `build_hvec_get_<T>(v, i)` call as a hoisted or proven-in-bounds read, or `None`.
    pub(super) fn hoisted_get_call(
        &self,
        func_str: &str,
        args: &[MirValue],
        dest: Option<LocalId>,
        locals: &[MirLocal],
    ) -> Option<String> {
        let suffix = func_str.strip_prefix("build_hvec_get_")?;
        let d = dest?;
        if args.len() != 2 {
            return None;
        }
        let MirValue::Local(v) = &args[0] else {
            return None;
        };
        let MirType::Vec(elem) = &locals.get(v.0 as usize)?.ty else {
            return None;
        };
        if Self::hvec_elem_suffix(elem) != suffix {
            return None;
        }
        let index_str = self.value_to_c(&args[1], locals);
        let d_name = self.local_name(d, locals);
        if let Some(read) = self.hoisted_vec_read(&args[0], &index_str, elem, locals) {
            return Some(format!("{d_name} = {read};\n"));
        }
        if self.current_vec_bounds_safe && hoistable_elem(elem) {
            let ct = self.type_to_c(elem);
            let v_name = self.local_name(*v, locals);
            return Some(format!(
                "{d_name} = (({ct}*)({v_name}).inner->ptr)[(size_t)({index_str})];\n"
            ));
        }
        None
    }

    /// A `build_hvec_set_<T>(v, i, x)` call as a hoisted or proven-in-bounds write, or `None`.
    pub(super) fn hoisted_set_call(
        &self,
        func_str: &str,
        args: &[MirValue],
        dest: Option<LocalId>,
        locals: &[MirLocal],
    ) -> Option<String> {
        let suffix = func_str.strip_prefix("build_hvec_set_")?;
        let non_void_dest = dest.is_some_and(|d| {
            !matches!(locals.get(d.0 as usize).map(|l| &l.ty), Some(MirType::Void))
        });
        if non_void_dest || args.len() != 3 {
            return None;
        }
        let MirValue::Local(v) = &args[0] else {
            return None;
        };
        let MirType::Vec(elem) = &locals.get(v.0 as usize)?.ty else {
            return None;
        };
        if Self::hvec_elem_suffix(elem) != suffix {
            return None;
        }
        let index_str = self.value_to_c(&args[1], locals);
        if let Some(writes) = self
            .current_hoist_emit_opt
            .call_rmw
            .get(&self.current_block_id)
        {
            if let Some(w) = self.emit_rmw_struct_fields(&args[0], &index_str, writes, locals) {
                return Some(w);
            }
        }
        let rvalue = self.value_to_c(&args[2], locals);
        if let Some(w) = self.hoisted_vec_write(&args[0], &index_str, elem, &rvalue) {
            return Some(w);
        }
        if self.current_vec_bounds_safe && hoistable_elem(elem) {
            let ct = self.type_to_c(elem);
            let v_name = self.local_name(*v, locals);
            return Some(format!(
                "    (({ct}*)({v_name}).inner->ptr)[(size_t)({index_str})] = {rvalue};\n"
            ));
        }
        None
    }

    /// `v[i] = x` as a hoisted write, or `None` to take the runtime path. A
    /// struct element keeps the struct setter's abort message.
    pub(super) fn hoisted_vec_write(
        &self,
        base: &MirValue,
        index_str: &str,
        elem_ty: &MirType,
        rvalue: &str,
    ) -> Option<String> {
        let hoist = self.current_vec_hoist.as_ref()?;
        if let Some(p) = hoist.param_for(base) {
            if !hoistable_elem(elem_ty) || self.hoisted_elem(p)? != elem_ty {
                return None;
            }
            let ct = self.type_to_c(elem_ty);
            if self.current_vec_bounds_safe {
                if self.opt_level >= 2 {
                    return Some(format!(
                        "bl_vtp_{id}[(size_t)({index_str})] = {rvalue};\n",
                        id = p.0
                    ));
                }
                return Some(format!(
                    "(({ct}*)bl_vp_{id})[(size_t)({index_str})] = {rvalue};\n",
                    id = p.0
                ));
            }
            if self.current_self_rec_hoist.is_some() {
                let chk = if Self::vec_elem_needs_sized_wrapper(elem_ty) {
                    "bl_vchk_fast_set"
                } else {
                    "bl_vchk_fast"
                };
                return Some(format!(
                    "bl_vtp_{id}[{chk}(bl_vn_{id}, (size_t)({index_str}))] = {rvalue};\n",
                    id = p.0
                ));
            }
            if self.opt_level >= 2 {
                let chk = if Self::vec_elem_needs_sized_wrapper(elem_ty) {
                    "bl_vchk_set"
                } else {
                    "bl_vchk"
                };
                return Some(format!(
                    "bl_vtp_{id}[{chk}(bl_vv_{id}, bl_vn_{id}, sizeof({ct}), (size_t)({index_str}))] = {rvalue};\n",
                    id = p.0
                ));
            }
            let at = if Self::vec_elem_needs_sized_wrapper(elem_ty) {
                "bl_vat_set"
            } else {
                "bl_vat"
            };
            return Some(format!(
                "*({ct}*){at}(bl_vv_{id}, bl_vp_{id}, bl_vn_{id}, sizeof({ct}), (size_t)({index_str})) = {rvalue};\n",
                id = p.0
            ));
        }
        if let Some(lplan) = hoist.local_for(base, self.current_block_id) {
            if !hoistable_elem(elem_ty) || &lplan.elem != elem_ty {
                return None;
            }
            let ct = self.type_to_c(elem_ty);
            let id = lplan.root.0;
            let rhs_cast = if let Some(nw) = lplan.storage_width {
                format!("({})({})", nw.c_type(), rvalue)
            } else {
                rvalue.to_string()
            };
            if self.current_vec_bounds_safe {
                return Some(format!(
                    "bl_lvp_{id}[(size_t)({index_str})] = {rhs_cast};\n"
                ));
            }
            if lplan.sra_cap.is_some() {
                return Some(format!(
                    "bl_lvp_{id}[bl_idx_chk((long long)({index_str}), bl_lvn_{id})] = {rhs_cast};\n"
                ));
            }
            if self.opt_level >= 2 {
                let chk = if Self::vec_elem_needs_sized_wrapper(elem_ty) {
                    "bl_vchk_set"
                } else {
                    "bl_vchk"
                };
                return Some(format!(
                    "bl_lvp_{id}[{chk}(bl_lvv_{id}, bl_lvn_{id}, sizeof({ct}), (size_t)({index_str}))] = {rvalue};\n"
                ));
            }
            let at = if Self::vec_elem_needs_sized_wrapper(elem_ty) {
                "bl_vat_set"
            } else {
                "bl_vat"
            };
            return Some(format!(
                "*({ct}*){at}(bl_lvv_{id}, (char*)bl_lvp_{id}, bl_lvn_{id}, sizeof({ct}), (size_t)({index_str})) = {rvalue};\n"
            ));
        }
        None
    }
}
