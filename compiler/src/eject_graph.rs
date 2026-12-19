// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
//
// `buildc eject`: Symmetric Zero-Lock-In Enterprise Exit Engine.
// Lifts multi-module `.bld` codebases (module DAGs, topological `struct` graphs,
// `Vec<T>` dynamic containers, declared + transitive `~ Effect` capability graphs,
// rich struct/Vec functions, and scalar functions) plus `.tsv`/`.csv` datasets into
// standalone ISO C11 (`standalone.h` + `standalone.c` + `Makefile`), Rust, Go,
// Python, TypeScript, WebAssembly Component WIT IDL, OpenAPI 3.1 contracts,
// ANSI SQL, NDJSON, and a SHA-256-verified `eject_receipt.json` parity bundle.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{json, Value};

use crate::rosetta_ast::RosettaFn;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EjectType {
    I64,
    U64,
    Usize,
    U8,
    F64,
    Bool,
    Str,
    Unit,
    Vec(Box<EjectType>),
    Ref { mutable: bool, inner: Box<EjectType> },
    Struct(String),
}

impl EjectType {
    fn parse(raw: &str) -> Self {
        let s = raw.trim();
        if s.is_empty() || s == "()" {
            return Self::Unit;
        }
        if let Some(rest) = s.strip_prefix("&mut ") {
            return Self::Ref {
                mutable: true,
                inner: Box::new(Self::parse(rest)),
            };
        }
        if let Some(rest) = s.strip_prefix('&') {
            let trimmed = rest.trim();
            if trimmed == "str" {
                return Self::Str;
            }
            return Self::Ref {
                mutable: false,
                inner: Box::new(Self::parse(trimmed)),
            };
        }
        if let Some(inner) = s.strip_prefix("Vec<").and_then(|r| r.strip_suffix('>')) {
            return Self::Vec(Box::new(Self::parse(inner)));
        }
        match s {
            "i64" | "i32" | "i16" | "i8" | "isize" | "i128" => Self::I64,
            "u64" | "u32" | "u16" | "u128" => Self::U64,
            "usize" => Self::Usize,
            "u8" => Self::U8,
            "f64" | "f32" => Self::F64,
            "bool" => Self::Bool,
            "String" | "str" => Self::Str,
            other => Self::Struct(other.to_string()),
        }
    }

    fn referenced_structs(&self, out: &mut BTreeSet<String>) {
        match self {
            Self::Struct(name) => {
                out.insert(name.clone());
            }
            Self::Vec(inner) | Self::Ref { inner, .. } => inner.referenced_structs(out),
            _ => {}
        }
    }

    pub(crate) fn collect_vec_elems(&self, out: &mut Vec<EjectType>) {
        match self {
            Self::Vec(inner) => {
                inner.collect_vec_elems(out);
                if !out.contains(inner) {
                    out.push((**inner).clone());
                }
            }
            Self::Ref { inner, .. } => inner.collect_vec_elems(out),
            _ => {}
        }
    }

    pub(crate) fn has_vec(&self) -> bool {
        match self {
            Self::Vec(_) => true,
            Self::Ref { inner, .. } => inner.has_vec(),
            _ => false,
        }
    }

    fn c_vec_slug(&self) -> String {
        match self {
            Self::I64 => "i64".to_string(),
            Self::U64 => "u64".to_string(),
            Self::Usize => "usize".to_string(),
            Self::U8 => "u8".to_string(),
            Self::F64 => "f64".to_string(),
            Self::Bool => "bool".to_string(),
            Self::Str => "str".to_string(),
            Self::Struct(n) => n.to_ascii_lowercase(),
            Self::Vec(inner) => format!("vec_{}", inner.c_vec_slug()),
            Self::Ref { inner, .. } => inner.c_vec_slug(),
            Self::Unit => "u8".to_string(),
        }
    }

    fn to_c(&self) -> String {
        match self {
            Self::I64 => "int64_t".to_string(),
            Self::U64 => "uint64_t".to_string(),
            Self::Usize => "size_t".to_string(),
            Self::U8 => "uint8_t".to_string(),
            Self::F64 => "double".to_string(),
            Self::Bool => "bool".to_string(),
            Self::Str => "const char *".to_string(),
            Self::Unit => "void".to_string(),
            Self::Vec(inner) => format!("bl_vec_{}_t", inner.c_vec_slug()),
            Self::Ref { mutable, inner } => {
                let c_in = inner.to_c();
                if *mutable {
                    format!("{c_in} *")
                } else {
                    format!("const {c_in} *")
                }
            }
            Self::Struct(name) => name.clone(),
        }
    }

    fn to_rust(&self) -> String {
        match self {
            Self::I64 => "i64".to_string(),
            Self::U64 => "u64".to_string(),
            Self::Usize => "usize".to_string(),
            Self::U8 => "u8".to_string(),
            Self::F64 => "f64".to_string(),
            Self::Bool => "bool".to_string(),
            Self::Str => "String".to_string(),
            Self::Unit => "()".to_string(),
            Self::Vec(inner) => format!("Vec<{}>", inner.to_rust()),
            Self::Ref { mutable, inner } => {
                if *mutable {
                    format!("&mut {}", inner.to_rust())
                } else {
                    format!("&{}", inner.to_rust())
                }
            }
            Self::Struct(name) => name.clone(),
        }
    }

    fn to_go(&self) -> String {
        match self {
            Self::I64 => "int64".to_string(),
            Self::U64 | Self::Usize => "uint64".to_string(),
            Self::U8 => "byte".to_string(),
            Self::F64 => "float64".to_string(),
            Self::Bool => "bool".to_string(),
            Self::Str => "string".to_string(),
            Self::Unit => "".to_string(),
            Self::Vec(inner) => format!("[]{}", inner.to_go()),
            Self::Ref { inner, .. } => format!("*{}", inner.to_go()),
            Self::Struct(name) => name.clone(),
        }
    }

    fn to_python(&self) -> String {
        match self {
            Self::I64 | Self::U64 | Self::Usize | Self::U8 => "int".to_string(),
            Self::F64 => "float".to_string(),
            Self::Bool => "bool".to_string(),
            Self::Str => "str".to_string(),
            Self::Unit => "None".to_string(),
            Self::Vec(inner) => format!("list[{}]", inner.to_python()),
            Self::Ref { inner, .. } => inner.to_python(),
            Self::Struct(name) => name.clone(),
        }
    }

    fn to_ts(&self) -> String {
        match self {
            Self::I64 | Self::U64 | Self::Usize | Self::U8 | Self::F64 => "number".to_string(),
            Self::Bool => "boolean".to_string(),
            Self::Str => "string".to_string(),
            Self::Unit => "void".to_string(),
            Self::Vec(inner) => format!("{}[]", inner.to_ts()),
            Self::Ref { inner, .. } => inner.to_ts(),
            Self::Struct(name) => name.clone(),
        }
    }

    fn to_wit(&self) -> String {
        match self {
            Self::I64 => "s64".to_string(),
            Self::U64 | Self::Usize => "u64".to_string(),
            Self::U8 => "u8".to_string(),
            Self::F64 => "f64".to_string(),
            Self::Bool => "bool".to_string(),
            Self::Str => "string".to_string(),
            Self::Unit => "s64".to_string(),
            Self::Vec(inner) => format!("list<{}>", inner.to_wit()),
            Self::Ref { inner, .. } => inner.to_wit(),
            Self::Struct(name) => to_kebab_ident(name),
        }
    }

    fn to_openapi_schema(&self) -> Value {
        match self {
            Self::I64 => json!({ "type": "integer", "format": "int64" }),
            Self::U64 | Self::Usize => json!({ "type": "integer", "minimum": 0 }),
            Self::U8 => json!({ "type": "integer", "minimum": 0, "maximum": 255 }),
            Self::F64 => json!({ "type": "number", "format": "double" }),
            Self::Bool => json!({ "type": "boolean" }),
            Self::Str => json!({ "type": "string" }),
            Self::Unit => json!({ "type": "null" }),
            Self::Vec(inner) => json!({
                "type": "array",
                "items": inner.to_openapi_schema(),
            }),
            Self::Ref { inner, .. } => inner.to_openapi_schema(),
            Self::Struct(name) => json!({
                "$ref": format!("#/components/schemas/{name}"),
            }),
        }
    }

    pub(crate) fn to_bld_canonical(&self) -> String {
        self.to_rust()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct LiftedParam {
    pub(crate) name: String,
    pub(crate) is_mut: bool,
    pub(crate) ty: EjectType,
}

#[derive(Clone, Debug)]
pub(crate) struct LiftedStruct {
    pub(crate) module: String,
    pub(crate) name: String,
    pub(crate) fields: Vec<(String, EjectType)>,
}

#[derive(Clone, Debug)]
pub(crate) struct LiftedFnMeta {
    pub(crate) module: String,
    pub(crate) name: String,
    pub(crate) params: Vec<LiftedParam>,
    pub(crate) ret: EjectType,
    pub(crate) declared_effects: Vec<String>,
    pub(crate) transitive_effects: Vec<String>,
    pub(crate) calls: Vec<String>,
    pub(crate) raw_body: String,
    pub(crate) is_scalar_i64: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct LiftedModule {
    pub(crate) name: String,
    pub(crate) rel_file: String,
    pub(crate) imports: Vec<String>,
}

fn to_kebab_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let chars: Vec<char> = name.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if ch.is_ascii_uppercase() {
            let prev_lower = idx > 0 && chars[idx - 1].is_ascii_lowercase();
            let next_lower = idx + 1 < chars.len() && chars[idx + 1].is_ascii_lowercase();
            if idx > 0 && (prev_lower || next_lower) && !out.ends_with('-') {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed.to_string()
    }
}

fn to_pascal_ident(name: &str) -> String {
    let mut out = String::new();
    let mut upper_next = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if upper_next {
                out.push(ch.to_ascii_uppercase());
                upper_next = false;
            } else {
                out.push(ch);
            }
        } else {
            upper_next = true;
        }
    }
    if out.is_empty() {
        "Field".to_string()
    } else {
        out
    }
}

pub(crate) fn module_name_for_path(root: &Path, file: &Path) -> (String, String) {
    if root.is_file() {
        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("main")
            .to_string();
        let fname = file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("main.bld")
            .to_string();
        return (stem, fname);
    }
    let rel = file.strip_prefix(root).unwrap_or(file);
    let rel_str = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/");
    let mut parts: Vec<String> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .map(str::to_string)
        .collect();
    if let Some(last) = parts.last_mut() {
        if let Some(stripped) = last.strip_suffix(".bld") {
            *last = stripped.to_string();
        }
    }
    let mod_name = if parts.is_empty() {
        "main".to_string()
    } else {
        parts.join("::")
    };
    (mod_name, rel_str)
}

pub(crate) fn strip_line_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let mut in_str = false;
        let mut prev_bs = false;
        let bytes = line.as_bytes();
        let mut cut = line.len();
        let mut idx = 0;
        while idx < bytes.len() {
            let b = bytes[idx];
            if b == b'"' && !prev_bs {
                in_str = !in_str;
            } else if !in_str && idx + 1 < bytes.len() && b == b'/' && bytes[idx + 1] == b'/' {
                cut = idx;
                break;
            }
            prev_bs = !prev_bs && b == b'\\';
            idx += 1;
        }
        out.push_str(&line[..cut]);
        out.push('\n');
    }
    out
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth_angle = 0i32;
    let mut depth_paren = 0i32;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' => depth_angle += 1,
            '>' => {
                if depth_angle > 0 {
                    depth_angle -= 1;
                }
            }
            '(' => depth_paren += 1,
            ')' => {
                if depth_paren > 0 {
                    depth_paren -= 1;
                }
            }
            ',' if depth_angle == 0 && depth_paren == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn find_matching_brace(text: &str, open_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx).copied() != Some(b'{') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_str = false;
    let mut prev_bs = false;
    let mut i = open_idx;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' && !prev_bs {
            in_str = !in_str;
        } else if !in_str {
            if b == b'{' {
                depth += 1;
            } else if b == b'}' {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        prev_bs = !prev_bs && b == b'\\';
        i += 1;
    }
    None
}

fn find_matching_paren(text: &str, open_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx).copied() != Some(b'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(crate) fn parse_module_imports(clean: &str) -> Vec<String> {
    let mut imports = BTreeSet::new();
    for line in clean.lines() {
        let t = line.trim();
        let rest_mod = t
            .strip_prefix("pub mod ")
            .or_else(|| t.strip_prefix("mod "));
        if let Some(m) = rest_mod {
            if let Some(name) = m.strip_suffix(';') {
                let ident = name.trim();
                if !ident.is_empty() && ident.bytes().all(is_ident_byte) {
                    imports.insert(ident.to_string());
                }
            }
        }
        let rest_use = t
            .strip_prefix("pub use ")
            .or_else(|| t.strip_prefix("use "));
        if let Some(u) = rest_use {
            if let Some(path) = u.strip_suffix(';') {
                let root_seg = path
                    .trim()
                    .trim_start_matches("crate::")
                    .split("::")
                    .next()
                    .unwrap_or("")
                    .trim();
                if !root_seg.is_empty() && root_seg.bytes().all(is_ident_byte) {
                    imports.insert(root_seg.to_string());
                }
            }
        }
    }
    imports.into_iter().collect()
}

pub(crate) fn parse_structs_in_module(module: &str, clean: &str) -> Vec<LiftedStruct> {
    let mut out = Vec::new();
    let bytes = clean.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if clean[i..].starts_with("struct ") && (i == 0 || !is_ident_byte(bytes[i - 1])) {
            let name_start = i + 7;
            let mut cursor = name_start;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            let ident_start = cursor;
            while cursor < bytes.len() && is_ident_byte(bytes[cursor]) {
                cursor += 1;
            }
            let name = clean[ident_start..cursor].trim().to_string();
            while cursor < bytes.len() && bytes[cursor] != b'{' && bytes[cursor] != b';' {
                cursor += 1;
            }
            if !name.is_empty() && cursor < bytes.len() && bytes[cursor] == b'{' {
                if let Some(close_idx) = find_matching_brace(clean, cursor) {
                    let body = &clean[cursor + 1..close_idx];
                    let mut fields = Vec::new();
                    for entry in split_top_level_commas(body) {
                        let e = entry.trim().trim_start_matches("pub ").trim();
                        if let Some(colon) = e.find(':') {
                            let fname = e[..colon].trim();
                            let fty = e[colon + 1..].trim();
                            if !fname.is_empty() && !fty.is_empty() {
                                fields.push((fname.to_string(), EjectType::parse(fty)));
                            }
                        }
                    }
                    out.push(LiftedStruct {
                        module: module.to_string(),
                        name,
                        fields,
                    });
                    i = close_idx + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn parse_effects_clause(clause: &str) -> Vec<String> {
    let mut effects = BTreeSet::new();
    for raw in clause.split([',', '+']) {
        let tok = raw.trim().trim_start_matches('~').trim();
        if !tok.is_empty() && tok.bytes().all(is_ident_byte) {
            effects.insert(tok.to_string());
        }
    }
    effects.into_iter().collect()
}

pub(crate) fn parse_fns_in_module(module: &str, clean: &str) -> Vec<LiftedFnMeta> {
    let mut out = Vec::new();
    let bytes = clean.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if clean[i..].starts_with("fn ") && (i == 0 || !is_ident_byte(bytes[i - 1])) {
            let mut cursor = i + 3;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            let name_start = cursor;
            while cursor < bytes.len() && is_ident_byte(bytes[cursor]) {
                cursor += 1;
            }
            let name = clean[name_start..cursor].trim().to_string();
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if !name.is_empty() && cursor < bytes.len() && bytes[cursor] == b'(' {
                if let Some(close_paren) = find_matching_paren(clean, cursor) {
                    let params_str = &clean[cursor + 1..close_paren];
                    let mut after_paren = close_paren + 1;
                    while after_paren < bytes.len()
                        && bytes[after_paren] != b'{'
                        && bytes[after_paren] != b';'
                    {
                        after_paren += 1;
                    }
                    if after_paren < bytes.len() && bytes[after_paren] == b'{' {
                        if let Some(close_brace) = find_matching_brace(clean, after_paren) {
                            let tail_sig = clean[close_paren + 1..after_paren].trim();
                            let (ret_part, eff_part) = if let Some(tilde) = tail_sig.find('~') {
                                (tail_sig[..tilde].trim(), &tail_sig[tilde + 1..])
                            } else {
                                (tail_sig, "")
                            };
                            let ret_ty = if let Some(arrow) = ret_part.strip_prefix("->") {
                                EjectType::parse(arrow)
                            } else {
                                EjectType::Unit
                            };
                            let declared_effects = parse_effects_clause(eff_part);

                            let mut params = Vec::new();
                            for p in split_top_level_commas(params_str) {
                                let raw_p = p.trim();
                                let (is_mut, pt) = if let Some(rest) = raw_p.strip_prefix("mut ") {
                                    (true, rest.trim())
                                } else {
                                    (false, raw_p)
                                };
                                if let Some(colon) = pt.find(':') {
                                    let pname = pt[..colon].trim();
                                    let pty = pt[colon + 1..].trim();
                                    if !pname.is_empty() && !pty.is_empty() {
                                        params.push(LiftedParam {
                                            name: pname.to_string(),
                                            is_mut,
                                            ty: EjectType::parse(pty),
                                        });
                                    }
                                }
                            }
                            let is_scalar_i64 = !params.is_empty()
                                && params.iter().all(|p| p.ty == EjectType::I64)
                                && ret_ty == EjectType::I64;
                            let raw_body = clean[after_paren + 1..close_brace].to_string();
                            out.push(LiftedFnMeta {
                                module: module.to_string(),
                                name,
                                params,
                                ret: ret_ty,
                                declared_effects,
                                transitive_effects: Vec::new(),
                                calls: Vec::new(),
                                raw_body,
                                is_scalar_i64,
                            });
                            i = close_brace + 1;
                            continue;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    out
}

fn discover_calls_in_body(
    body: &str,
    known_fns: &BTreeSet<String>,
    self_name: &str,
) -> Vec<String> {
    let mut called = BTreeSet::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if is_ident_byte(bytes[i]) && !bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let ident = &body[start..i];
            let mut look = i;
            while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            let is_method = start > 0 && bytes[start - 1] == b'.';
            if !is_method
                && look < bytes.len()
                && bytes[look] == b'('
                && ident != self_name
                && known_fns.contains(ident)
            {
                called.insert(ident.to_string());
            }
            continue;
        }
        i += 1;
    }
    called.into_iter().collect()
}

pub(crate) fn topo_sort_modules(modules: &[LiftedModule]) -> Vec<String> {
    let known: BTreeMap<String, &LiftedModule> =
        modules.iter().map(|m| (m.name.clone(), m)).collect();
    let short_to_full: BTreeMap<String, String> = modules
        .iter()
        .map(|m| {
            let short = m.name.rsplit("::").next().unwrap_or(&m.name).to_string();
            (short, m.name.clone())
        })
        .collect();

    let mut visited = BTreeSet::new();
    let mut order = Vec::new();

    fn visit(
        name: &str,
        known: &BTreeMap<String, &LiftedModule>,
        short_to_full: &BTreeMap<String, String>,
        visited: &mut BTreeSet<String>,
        order: &mut Vec<String>,
    ) {
        if !visited.insert(name.to_string()) {
            return;
        }
        if let Some(m) = known.get(name) {
            for imp in &m.imports {
                let target = if known.contains_key(imp) {
                    Some(imp.as_str())
                } else {
                    short_to_full.get(imp).map(String::as_str)
                };
                if let Some(t) = target {
                    visit(t, known, short_to_full, visited, order);
                }
            }
        }
        order.push(name.to_string());
    }

    for m in modules {
        visit(&m.name, &known, &short_to_full, &mut visited, &mut order);
    }
    order
}

pub(crate) fn topo_sort_structs(structs: &[LiftedStruct]) -> Vec<LiftedStruct> {
    let by_name: BTreeMap<String, &LiftedStruct> =
        structs.iter().map(|s| (s.name.clone(), s)).collect();
    let mut visited = BTreeSet::new();
    let mut ordered = Vec::new();

    fn visit(
        name: &str,
        by_name: &BTreeMap<String, &LiftedStruct>,
        visited: &mut BTreeSet<String>,
        ordered: &mut Vec<LiftedStruct>,
    ) {
        if !visited.insert(name.to_string()) {
            return;
        }
        if let Some(st) = by_name.get(name) {
            let mut deps = BTreeSet::new();
            for (_, fty) in &st.fields {
                fty.referenced_structs(&mut deps);
            }
            for dep in deps {
                if dep != name && by_name.contains_key(&dep) {
                    visit(&dep, by_name, visited, ordered);
                }
            }
            ordered.push((*st).clone());
        }
    }

    for st in structs {
        visit(&st.name, &by_name, &mut visited, &mut ordered);
    }
    ordered
}

pub(crate) fn compute_transitive_effects(fns: &mut [LiftedFnMeta]) {
    let known_names: BTreeSet<String> = fns.iter().map(|f| f.name.clone()).collect();
    for f in fns.iter_mut() {
        f.calls = discover_calls_in_body(&f.raw_body, &known_names, &f.name);
        f.transitive_effects = f.declared_effects.clone();
    }
    let mut eff_map: BTreeMap<String, BTreeSet<String>> = fns
        .iter()
        .map(|f| {
            (
                f.name.clone(),
                f.declared_effects.iter().cloned().collect(),
            )
        })
        .collect();
    let call_map: BTreeMap<String, Vec<String>> = fns
        .iter()
        .map(|f| (f.name.clone(), f.calls.clone()))
        .collect();

    let mut changed = true;
    while changed {
        changed = false;
        for (fname, callees) in &call_map {
            let mut add = Vec::new();
            for callee in callees {
                if let Some(ceffs) = eff_map.get(callee) {
                    add.extend(ceffs.iter().cloned());
                }
            }
            if let Some(cur) = eff_map.get_mut(fname) {
                for e in add {
                    if cur.insert(e) {
                        changed = true;
                    }
                }
            }
        }
    }

    for f in fns.iter_mut() {
        if let Some(set) = eff_map.get(&f.name) {
            f.transitive_effects = set.iter().cloned().collect();
        }
    }
}

fn normalize_rust_body_for_eject(raw_body: &str) -> String {
    let mut out = String::with_capacity(raw_body.len() + 32);
    for line in raw_body.lines() {
        let replaced = line.replace("println(", "println!(");
        out.push_str(&replaced);
        out.push('\n');
    }
    out
}

pub(crate) fn emit_c_header(
    structs: &[LiftedStruct],
    vec_elems: &[EjectType],
    unique_effects: &[String],
    fns: &[LiftedFnMeta],
) -> String {
    let mut h = String::from(concat!(
        "/* Clean-room ISO C11 multi-module header generated by `buildc eject` */\n",
        "#ifndef BUILDLANG_EJECT_STANDALONE_H\n",
        "#define BUILDLANG_EJECT_STANDALONE_H\n\n",
        "#include <stdbool.h>\n",
        "#include <stddef.h>\n",
        "#include <stdint.h>\n",
        "#include <stdlib.h>\n\n",
        "#define BL_EJECT_DEF_VEC(TypeName, Prefix, ElemType) \\\n",
        "typedef struct TypeName { ElemType *data; size_t len; size_t cap; } TypeName; \\\n",
        "static inline TypeName Prefix##_new(void) { TypeName v = { NULL, 0, 0 }; return v; } \\\n",
        "static inline void Prefix##_push(TypeName *v, ElemType item) { \\\n",
        "    if (v->len == v->cap) { \\\n",
        "        size_t ncap = v->cap == 0 ? 4 : v->cap * 2; \\\n",
        "        ElemType *nbuf = (ElemType *)realloc(v->data, ncap * sizeof(ElemType)); \\\n",
        "        if (!nbuf) return; \\\n",
        "        v->data = nbuf; \\\n",
        "        v->cap = ncap; \\\n",
        "    } \\\n",
        "    v->data[v->len++] = item; \\\n",
        "} \\\n",
        "static inline void Prefix##_free(TypeName *v) { ",
        "free(v->data); v->data = NULL; v->len = 0; v->cap = 0; }\n\n",
    ));

    if !unique_effects.is_empty() {
        h.push_str("/* Explicit capability effect tokens */\n");
        for eff in unique_effects {
            let _ = writeln!(
                h,
                "typedef struct BlCap_{eff} {{ void *provider; }} BlCap_{eff};"
            );
        }
        h.push_str("typedef struct BlEffectContext {\n");
        for eff in unique_effects {
            let field = eff.to_ascii_lowercase();
            let _ = writeln!(h, "    BlCap_{eff} {field};");
        }
        h.push_str("} BlEffectContext;\n\n");
    }

    let prim_vecs: Vec<&EjectType> = vec_elems
        .iter()
        .filter(|e| !matches!(e, EjectType::Struct(_) | EjectType::Vec(_)))
        .collect();
    for elem in prim_vecs {
        let slug = elem.c_vec_slug();
        let cty = elem.to_c();
        let _ = writeln!(
            h,
            "BL_EJECT_DEF_VEC(bl_vec_{slug}_t, bl_vec_{slug}, {cty})"
        );
    }
    if !vec_elems.is_empty() {
        h.push('\n');
    }

    let struct_vec_slugs: BTreeSet<String> = vec_elems
        .iter()
        .filter_map(|e| match e {
            EjectType::Struct(n) => Some(n.clone()),
            _ => None,
        })
        .collect();

    for st in structs {
        let _ = writeln!(h, "/* Module: {} */", st.module);
        let _ = writeln!(h, "typedef struct {} {{", st.name);
        if st.fields.is_empty() {
            h.push_str("    uint8_t _empty;\n");
        } else {
            for (fname, fty) in &st.fields {
                let _ = writeln!(h, "    {} {};", fty.to_c(), fname);
            }
        }
        let _ = writeln!(h, "}} {};\n", st.name);
        if struct_vec_slugs.contains(&st.name) {
            let slug = st.name.to_ascii_lowercase();
            let _ = writeln!(
                h,
                "BL_EJECT_DEF_VEC(bl_vec_{slug}_t, bl_vec_{slug}, {})\n",
                st.name
            );
        }
    }

    for elem in vec_elems {
        if matches!(elem, EjectType::Vec(_)) {
            let slug = elem.c_vec_slug();
            let cty = elem.to_c();
            let _ = writeln!(
                h,
                "BL_EJECT_DEF_VEC(bl_vec_{slug}_t, bl_vec_{slug}, {cty})"
            );
        }
    }

    h.push_str("/* Exported function signatures */\n");
    for f in fns {
        if f.name == "main" {
            continue;
        }
        let ps: Vec<String> = if f.params.is_empty() {
            vec!["void".to_string()]
        } else {
            f.params
                .iter()
                .map(|p| format!("{} {}", p.ty.to_c(), p.name))
                .collect()
        };
        if !f.transitive_effects.is_empty() {
            let _ = writeln!(h, "/* effects: ~ {} */", f.transitive_effects.join(", "));
        }
        if f.is_scalar_i64 {
            let _ = writeln!(h, "{} {}({});", f.ret.to_c(), f.name, ps.join(", "));
        } else {
            let _ = writeln!(
                h,
                "/* typed graph signature: {} {}({}); */",
                f.ret.to_c(),
                f.name,
                ps.join(", ")
            );
        }
    }

    h.push_str("\n#endif /* BUILDLANG_EJECT_STANDALONE_H */\n");
    h
}

pub(crate) fn emit_rust_graph_preamble(
    modules: &[String],
    structs: &[LiftedStruct],
    unique_effects: &[String],
    rich_fns: &[LiftedFnMeta],
    rosetta_names: &BTreeSet<String>,
) -> String {
    let mut out = String::new();
    if !modules.is_empty() {
        let _ = writeln!(
            out,
            "// Topological module graph: {}\n",
            modules.join(" -> ")
        );
    }
    if !unique_effects.is_empty() {
        for eff in unique_effects {
            let _ = writeln!(out, "pub trait Cap{eff} {{}}");
        }
        out.push_str("\n#[derive(Clone, Copy, Debug, Default)]\npub struct RuntimeCapabilities;\n");
        for eff in unique_effects {
            let _ = writeln!(out, "impl Cap{eff} for RuntimeCapabilities {{}}");
        }
        out.push('\n');
    }
    for st in structs {
        let _ = writeln!(out, "/// Module: `{}`", st.module);
        out.push_str("#[derive(Clone, Debug, Default, PartialEq)]\n");
        let _ = writeln!(out, "pub struct {} {{", st.name);
        for (fname, fty) in &st.fields {
            let _ = writeln!(out, "    pub {fname}: {},", fty.to_rust());
        }
        out.push_str("}\n\n");
    }
    for f in rich_fns {
        if f.name == "main" || rosetta_names.contains(&f.name) {
            continue;
        }
        let ps: Vec<String> = f
            .params
            .iter()
            .map(|p| {
                let mut_kw = if p.is_mut { "mut " } else { "" };
                format!("{mut_kw}{}: {}", p.name, p.ty.to_rust())
            })
            .collect();
        let ret_clause = if f.ret == EjectType::Unit {
            String::new()
        } else {
            format!(" -> {}", f.ret.to_rust())
        };
        let _ = writeln!(
            out,
            "/// Module: `{}` | Declared effects: {:?} | Transitive effects: {:?}",
            f.module, f.declared_effects, f.transitive_effects
        );
        let _ = writeln!(out, "pub fn {}({}){ret_clause} {{", f.name, ps.join(", "));
        out.push_str(&normalize_rust_body_for_eject(&f.raw_body));
        out.push_str("}\n\n");
    }
    out
}

pub(crate) fn emit_go_graph_preamble(
    structs: &[LiftedStruct],
    unique_effects: &[String],
) -> String {
    let mut out = String::new();
    if !unique_effects.is_empty() {
        out.push_str("type EffectCapabilities interface {\n");
        for eff in unique_effects {
            let _ = writeln!(out, "\tHas{eff}() bool");
        }
        out.push_str("}\n\n");
    }
    for st in structs {
        let _ = writeln!(out, "// Module: {}", st.module);
        let _ = writeln!(out, "type {} struct {{", st.name);
        for (fname, fty) in &st.fields {
            let _ = writeln!(out, "\t{} {}", to_pascal_ident(fname), fty.to_go());
        }
        out.push_str("}\n\n");
    }
    out
}

pub(crate) fn emit_python_graph_preamble(
    structs: &[LiftedStruct],
    unique_effects: &[String],
) -> String {
    let mut out = String::new();
    if !structs.is_empty() || !unique_effects.is_empty() {
        out.push_str("from dataclasses import dataclass, field\nfrom typing import Protocol\n\n");
    }
    if !unique_effects.is_empty() {
        out.push_str("class EffectCapabilities(Protocol):\n");
        for eff in unique_effects {
            let _ = writeln!(
                out,
                "    def allow_{}(self) -> bool: ...",
                eff.to_ascii_lowercase()
            );
        }
        out.push('\n');
    }
    for st in structs {
        out.push_str("@dataclass\n");
        let _ = writeln!(out, "class {}:", st.name);
        if st.fields.is_empty() {
            out.push_str("    pass\n\n");
        } else {
            for (fname, fty) in &st.fields {
                if fty.has_vec() {
                    let _ = writeln!(
                        out,
                        "    {fname}: {} = field(default_factory=list)",
                        fty.to_python()
                    );
                } else {
                    let _ = writeln!(out, "    {fname}: {}", fty.to_python());
                }
            }
            out.push('\n');
        }
    }
    out
}

pub(crate) fn emit_ts_graph_preamble(
    structs: &[LiftedStruct],
    unique_effects: &[String],
) -> String {
    let mut out = String::new();
    if !unique_effects.is_empty() {
        out.push_str("export interface EffectCapabilities {\n");
        for eff in unique_effects {
            let _ = writeln!(out, "  readonly {}: boolean;", eff.to_ascii_lowercase());
        }
        out.push_str("}\n\n");
    }
    for st in structs {
        let _ = writeln!(out, "export interface {} {{", st.name);
        for (fname, fty) in &st.fields {
            let _ = writeln!(out, "  {fname}: {};", fty.to_ts());
        }
        out.push_str("}\n\n");
    }
    out
}

pub(crate) fn render_wit_interface(
    pkg_name: &str,
    structs: &[LiftedStruct],
    unique_effects: &[String],
    rich_fns: &[LiftedFnMeta],
    rosetta_fns: &[RosettaFn],
) -> String {
    let pkg_id = to_kebab_ident(pkg_name);
    let mut out = format!(
        "// Clean-room WebAssembly Component Model WIT interface exported by `buildc eject`\npackage enterprise:{pkg_id}@1.0.0;\n\n"
    );

    for eff in unique_effects {
        let eff_id = to_kebab_ident(eff);
        let _ = writeln!(
            out,
            "interface capability-{eff_id} {{\n    authorize: func() -> bool;\n}}\n"
        );
    }

    out.push_str("interface exported-functions {\n");
    for st in structs {
        let rec_name = to_kebab_ident(&st.name);
        let _ = writeln!(out, "    record {rec_name} {{");
        for (fname, fty) in &st.fields {
            let _ = writeln!(out, "        {}: {},", to_kebab_ident(fname), fty.to_wit());
        }
        out.push_str("    }\n");
    }

    let mut emitted_fn_names = BTreeSet::new();
    for f in rich_fns {
        if f.name == "main" {
            continue;
        }
        emitted_fn_names.insert(f.name.clone());
        let wit_fn = to_kebab_ident(&f.name);
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("{}: {}", to_kebab_ident(&p.name), p.ty.to_wit()))
            .collect();
        if f.ret == EjectType::Unit {
            let _ = writeln!(out, "    {wit_fn}: func({});", params.join(", "));
        } else {
            let _ = writeln!(
                out,
                "    {wit_fn}: func({}) -> {};",
                params.join(", "),
                f.ret.to_wit()
            );
        }
    }
    for rf in rosetta_fns {
        if emitted_fn_names.contains(&rf.name) {
            continue;
        }
        let wit_fn = to_kebab_ident(&rf.name);
        let params: Vec<String> = rf
            .params
            .iter()
            .map(|p| format!("{}: s64", to_kebab_ident(p)))
            .collect();
        let _ = writeln!(out, "    {wit_fn}: func({}) -> s64;", params.join(", "));
    }
    out.push_str("}\n\nworld standalone-service {\n");
    for eff in unique_effects {
        let eff_id = to_kebab_ident(eff);
        let _ = writeln!(out, "    import capability-{eff_id};");
    }
    out.push_str("    export exported-functions;\n}\n");
    out
}

pub(crate) fn render_openapi_contract(
    title: &str,
    topo_modules: &[String],
    structs: &[LiftedStruct],
    unique_effects: &[String],
    rich_fns: &[LiftedFnMeta],
    rosetta_fns: &[RosettaFn],
) -> Value {
    let mut schemas = serde_json::Map::new();
    for st in structs {
        let mut props = serde_json::Map::new();
        let mut req = Vec::new();
        for (fname, fty) in &st.fields {
            props.insert(fname.clone(), fty.to_openapi_schema());
            req.push(fname.clone());
        }
        schemas.insert(
            st.name.clone(),
            json!({
                "type": "object",
                "x-buildlang-module": st.module,
                "required": req,
                "properties": props,
            }),
        );
    }

    let mut paths = serde_json::Map::new();
    let mut seen = BTreeSet::new();
    for f in rich_fns {
        if f.name == "main" {
            continue;
        }
        seen.insert(f.name.clone());
        let mut props = serde_json::Map::new();
        let mut req = Vec::new();
        for p in &f.params {
            props.insert(p.name.clone(), p.ty.to_openapi_schema());
            req.push(p.name.clone());
        }
        paths.insert(
            format!("/rpc/{}", f.name),
            json!({
                "post": {
                    "operationId": f.name,
                    "summary": format!("Clean-room exported RPC endpoint for `{}`", f.name),
                    "x-buildlang-module": f.module,
                    "x-buildlang-declared-effects": f.declared_effects,
                    "x-buildlang-transitive-effects": f.transitive_effects,
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "required": req,
                                    "properties": props,
                                }
                            }
                        }
                    },
                    "responses": {
                        "200": {
                            "description": "Deterministic typed result",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "required": ["result"],
                                        "properties": {
                                            "result": f.ret.to_openapi_schema()
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        );
    }
    for rf in rosetta_fns {
        if seen.contains(&rf.name) {
            continue;
        }
        let mut props = serde_json::Map::new();
        for p in &rf.params {
            props.insert(p.clone(), json!({ "type": "integer", "format": "int64" }));
        }
        paths.insert(
            format!("/rpc/{}", rf.name),
            json!({
                "post": {
                    "operationId": rf.name,
                    "summary": format!("Clean-room exported RPC endpoint for `{}`", rf.name),
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "required": rf.params,
                                    "properties": props
                                }
                            }
                        }
                    },
                    "responses": {
                        "200": {
                            "description": "Deterministic int64 result",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "required": ["result"],
                                        "properties": {
                                            "result": { "type": "integer", "format": "int64" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        );
    }

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": format!("{title} - Zero-Lock-In Exit Contract"),
            "version": "1.0.0",
            "description": "Generated by `buildc eject` for zero-lock-in enterprise portability."
        },
        "x-buildlang-module-order": topo_modules,
        "x-buildlang-unique-effects": unique_effects,
        "components": {
            "schemas": schemas,
        },
        "paths": paths
    })
}
