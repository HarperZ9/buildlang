// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.

//! Self-recursive hoisted-vector worker splitting (`-O 3`).
//!
//! When a self-recursive function reads/writes hoisted `Vec<T>` parameters that
//! are passed unchanged into the same parameter slots on every self-call,
//! splitting into a `static` worker `<fn>__bl_rec` with `(bl_vtp_{id}, bl_vn_{id})`
//! passed directly in registers eliminates per-call `BuildVecHandle -> BuildVec*`
//! pointer/length reloads and enables GCC/Clang IPA-SRA to drop dead handle
//! parameters across the recursion tree.

use std::fmt::Write as _;

use super::vec_hoist::{vec_param_kind, VecHoist};
use super::CBackend;
use crate::codegen::ir::{MirFunction, MirLocal, MirTerminator, MirType, MirValue};
use crate::codegen::lower::c_abi::C_CONST_ANNOTATION;
use crate::codegen::CodegenResult;

#[derive(Debug, Clone)]
pub(super) struct SelfRecHoistPlan {
    pub(super) fn_c_name: String,
    pub(super) worker_c_name: String,
    pub(super) extra_call_args: Vec<String>,
}

pub(super) fn plan_self_rec_hoist(
    backend: &CBackend,
    func: &MirFunction,
    hoist: &VecHoist,
    has_any_drops: bool,
) -> Option<SelfRecHoistPlan> {
    if backend.opt_level < 3
        || has_any_drops
        || func.name.as_ref() == "main"
        || func.is_c_export
        || func.sig.is_variadic
        || backend.array_ret_out_param(&func.sig.ret).is_some()
        || matches!(func.sig.ret, MirType::FnPtr(_))
        || hoist.params().is_empty()
    {
        return None;
    }

    let params: Vec<&MirLocal> = func.locals.iter().filter(|l| l.is_param).collect();
    if params.is_empty()
        || params
            .iter()
            .any(|p| CBackend::is_array_param(p) || matches!(p.ty, MirType::FnPtr(_)))
    {
        return None;
    }

    let blocks = func.blocks.as_ref()?;
    let mut has_self_call = false;
    for b in blocks {
        if let Some(MirTerminator::Call {
            func: MirValue::Global(callee),
            args,
            ..
        }) = &b.terminator
        {
            if callee.as_ref() == func.name.as_ref() {
                if args.len() != params.len() {
                    return None;
                }
                for (idx, param) in params.iter().enumerate() {
                    if hoist.params().contains(&param.id)
                        && args[idx] != MirValue::Local(param.id)
                        && hoist.param_for(&args[idx]) != Some(param.id)
                    {
                        return None;
                    }
                }
                has_self_call = true;
            }
        }
    }
    if !has_self_call {
        return None;
    }

    let fn_c_name = CBackend::user_fn_emit_name(func.name.as_ref());
    let worker_c_name = format!("{fn_c_name}__bl_rec");
    let mut extra_call_args = Vec::with_capacity(hoist.params().len() * 2);
    for p in hoist.params() {
        if let Some(local) = func.locals.get(p.0 as usize) {
            if vec_param_kind(&local.ty).is_some() {
                extra_call_args.push(format!("bl_vtp_{}", p.0));
                extra_call_args.push(format!("bl_vn_{}", p.0));
            }
        }
    }
    if extra_call_args.is_empty() {
        return None;
    }

    Some(SelfRecHoistPlan {
        fn_c_name,
        worker_c_name,
        extra_call_args,
    })
}

fn c_param_sig_name(param: &MirLocal, idx: usize) -> String {
    param
        .name
        .as_ref()
        .map(|n| {
            let raw = n.to_string();
            if CBackend::is_c_reserved(&raw) {
                format!("_{raw}")
            } else {
                raw
            }
        })
        .unwrap_or_else(|| format!("arg{idx}"))
}

impl CBackend {
    pub(super) fn emit_self_rec_worker_signature(
        &mut self,
        func: &MirFunction,
        rec: &SelfRecHoistPlan,
        hoist: &VecHoist,
    ) -> CodegenResult<()> {
        let ret_type = self.type_to_c(&func.sig.ret);
        self.output.push_str("static ");
        self.emit_o3_fn_attributes(func);
        write!(self.output, "{ret_type} {}(", rec.worker_c_name).unwrap();

        let params: Vec<&MirLocal> = func.locals.iter().filter(|l| l.is_param).collect();
        for (i, param) in params.iter().enumerate() {
            if i > 0 {
                self.output.push_str(", ");
            }
            let pname = c_param_sig_name(param, i);
            let ty = param
                .annotations
                .iter()
                .find_map(|a| a.strip_prefix(C_CONST_ANNOTATION))
                .and_then(|levels| self.c_const_type(&param.ty, levels))
                .unwrap_or_else(|| self.type_to_c(&param.ty));
            write!(self.output, "{ty} {pname}").unwrap();
        }

        for p in hoist.params() {
            let Some(local) = func.locals.get(p.0 as usize) else {
                continue;
            };
            let Some((_, elem)) = vec_param_kind(&local.ty) else {
                continue;
            };
            let ct = self.type_to_c(elem);
            let restrict_kw = if hoist.restrict_params.contains(&p) {
                "__restrict "
            } else {
                ""
            };
            write!(
                self.output,
                ", {ct}* {restrict_kw}const bl_vtp_{id}, const size_t bl_vn_{id}",
                id = p.0
            )
            .unwrap();
        }
        self.output.push(')');
        Ok(())
    }

    pub(super) fn emit_self_rec_entry_wrapper(
        &mut self,
        func: &MirFunction,
        rec: &SelfRecHoistPlan,
        hoist: &VecHoist,
    ) -> CodegenResult<()> {
        self.generate_function_signature(func)?;
        self.output.push_str(" {\n");
        self.indent += 1;

        let params: Vec<&MirLocal> = func.locals.iter().filter(|l| l.is_param).collect();
        let mut call_args: Vec<String> = params
            .iter()
            .enumerate()
            .map(|(i, p)| c_param_sig_name(p, i))
            .collect();

        for p in hoist.params() {
            let Some(local) = func.locals.get(p.0 as usize) else {
                continue;
            };
            let Some((by_ptr, elem)) = vec_param_kind(&local.ty) else {
                continue;
            };
            let p_idx = params.iter().position(|pl| pl.id == p).unwrap_or(0);
            let cname = c_param_sig_name(local, p_idx);
            let ct = self.type_to_c(elem);
            let inner = if by_ptr {
                format!("({cname})->inner")
            } else {
                format!("{cname}.inner")
            };
            self.write_indent();
            writeln!(
                self.output,
                "BuildVec* const bl_vv_{id} = {inner}; if (BL_UNLIKELY(bl_vv_{id}->elem_size != sizeof({ct}))) bl_vec_layout_fail(bl_vv_{id}->elem_size, sizeof({ct}));",
                id = p.0
            )
            .unwrap();
            call_args.push(format!("({ct}*)bl_vv_{}->ptr", p.0));
            call_args.push(format!("bl_vv_{}->len", p.0));
        }

        self.write_indent();
        if matches!(func.sig.ret, MirType::Void) {
            writeln!(
                self.output,
                "{}({});",
                rec.worker_c_name,
                call_args.join(", ")
            )
            .unwrap();
        } else {
            writeln!(
                self.output,
                "return {}({});",
                rec.worker_c_name,
                call_args.join(", ")
            )
            .unwrap();
        }
        self.indent -= 1;
        self.output.push_str("}\n\n");
        Ok(())
    }
}
