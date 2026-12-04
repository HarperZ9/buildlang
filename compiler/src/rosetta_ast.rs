// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
//
// Universal 46x46 Rosetta AST Lifter, Cross-Language Idiomatic Emitter,
// and Deterministic Differential Parity Interpreter (`Lua <-> Odin <-> BuildLang <-> 46 Targets`).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EmitLang {
    BuildLang,
    Lua,
    Luau,
    Odin,
    Rust,
    C,
    Cpp,
    Zig,
    Go,
    JavaScript,
    TypeScript,
    Python,
    Julia,
    Mojo,
    Nim,
    Bend,
    CSharp,
    Java,
    Kotlin,
    Swift,
    Dart,
    Ruby,
    Php,
    Elixir,
    Gleam,
    Haskell,
    OCaml,
    Scala,
    Clojure,
    R,
    D,
    VLang,
    Crystal,
    Fortran,
    Cobol,
    Ada,
    Solidity,
    Move,
    Wgsl,
    Hlsl,
    Glsl,
    Msl,
    Cuda,
    Sql,
    Wat,
    Verilog,
}

impl EmitLang {
    pub(crate) const ALL_NAMES: &'static [&'static str] = &[
        "bld", "lua", "luau", "odin", "rust", "c", "cpp", "zig", "go", "js", "ts", "python",
        "julia", "mojo", "nim", "bend", "csharp", "java", "kotlin", "swift", "dart", "ruby", "php",
        "elixir", "gleam", "haskell", "ocaml", "scala", "clojure", "r", "d", "vlang", "crystal",
        "fortran", "cobol", "ada", "solidity", "move", "wgsl", "hlsl", "glsl", "msl", "cuda",
        "sql", "wat", "verilog",
    ];

    pub(crate) fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bld" | "buildlang" => Ok(Self::BuildLang),
            "lua" | "luajit" => Ok(Self::Lua),
            "luau" | "roblox" => Ok(Self::Luau),
            "odin" => Ok(Self::Odin),
            "rs" | "rust" => Ok(Self::Rust),
            "c" | "c99" | "c11" => Ok(Self::C),
            "cpp" | "c++" | "cxx" | "cc" => Ok(Self::Cpp),
            "zig" => Ok(Self::Zig),
            "go" | "golang" => Ok(Self::Go),
            "js" | "mjs" | "javascript" => Ok(Self::JavaScript),
            "ts" | "typescript" => Ok(Self::TypeScript),
            "py" | "python" => Ok(Self::Python),
            "jl" | "julia" => Ok(Self::Julia),
            "mojo" | "🔥" => Ok(Self::Mojo),
            "nim" => Ok(Self::Nim),
            "bend" | "hvm" => Ok(Self::Bend),
            "cs" | "csharp" | "c#" => Ok(Self::CSharp),
            "java" => Ok(Self::Java),
            "kt" | "kotlin" => Ok(Self::Kotlin),
            "swift" => Ok(Self::Swift),
            "dart" => Ok(Self::Dart),
            "rb" | "ruby" => Ok(Self::Ruby),
            "php" => Ok(Self::Php),
            "ex" | "exs" | "elixir" => Ok(Self::Elixir),
            "gleam" => Ok(Self::Gleam),
            "hs" | "haskell" => Ok(Self::Haskell),
            "ml" | "ocaml" => Ok(Self::OCaml),
            "scala" => Ok(Self::Scala),
            "clj" | "clojure" => Ok(Self::Clojure),
            "r" | "rlang" => Ok(Self::R),
            "d" | "dlang" => Ok(Self::D),
            "vlang" => Ok(Self::VLang),
            "cr" | "crystal" => Ok(Self::Crystal),
            "f90" | "f95" | "fortran" => Ok(Self::Fortran),
            "cob" | "cbl" | "cobol" => Ok(Self::Cobol),
            "adb" | "ada" | "spark" => Ok(Self::Ada),
            "sol" | "solidity" => Ok(Self::Solidity),
            "move" => Ok(Self::Move),
            "wgsl" | "webgpu" => Ok(Self::Wgsl),
            "hlsl" | "dx12" => Ok(Self::Hlsl),
            "glsl" => Ok(Self::Glsl),
            "msl" | "metal" => Ok(Self::Msl),
            "cu" | "cuda" | "hip" => Ok(Self::Cuda),
            "sql" | "bql" => Ok(Self::Sql),
            "wat" | "wasm" => Ok(Self::Wat),
            "v" | "verilog" | "rtl" => Ok(Self::Verilog),
            other => Err(format!(
                "unknown target '{other}' (46 supported targets: {})",
                Self::ALL_NAMES.join(", ")
            )),
        }
    }

    pub(crate) fn ext(self) -> &'static str {
        match self {
            Self::BuildLang => "bld",
            Self::Lua => "lua",
            Self::Luau => "luau",
            Self::Odin => "odin",
            Self::Rust => "rs",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Zig => "zig",
            Self::Go => "go",
            Self::JavaScript => "mjs",
            Self::TypeScript => "ts",
            Self::Python => "py",
            Self::Julia => "jl",
            Self::Mojo => "mojo",
            Self::Nim => "nim",
            Self::Bend => "bend",
            Self::CSharp => "cs",
            Self::Java => "java",
            Self::Kotlin => "kt",
            Self::Swift => "swift",
            Self::Dart => "dart",
            Self::Ruby => "rb",
            Self::Php => "php",
            Self::Elixir => "exs",
            Self::Gleam => "gleam",
            Self::Haskell => "hs",
            Self::OCaml => "ml",
            Self::Scala => "scala",
            Self::Clojure => "clj",
            Self::R => "R",
            Self::D => "d",
            Self::VLang => "vlang",
            Self::Crystal => "cr",
            Self::Fortran => "f90",
            Self::Cobol => "cbl",
            Self::Ada => "adb",
            Self::Solidity => "sol",
            Self::Move => "move",
            Self::Wgsl => "wgsl",
            Self::Hlsl => "hlsl",
            Self::Glsl => "glsl",
            Self::Msl => "metal",
            Self::Cuda => "cu",
            Self::Sql => "sql",
            Self::Wat => "wat",
            Self::Verilog => "v",
        }
    }

    pub(crate) fn canonical_name(self) -> &'static str {
        match self {
            Self::BuildLang => "buildlang",
            Self::Lua => "lua",
            Self::Luau => "luau",
            Self::Odin => "odin",
            Self::Rust => "rust",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Zig => "zig",
            Self::Go => "go",
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
            Self::Python => "python",
            Self::Julia => "julia",
            Self::Mojo => "mojo",
            Self::Nim => "nim",
            Self::Bend => "bend",
            Self::CSharp => "csharp",
            Self::Java => "java",
            Self::Kotlin => "kotlin",
            Self::Swift => "swift",
            Self::Dart => "dart",
            Self::Ruby => "ruby",
            Self::Php => "php",
            Self::Elixir => "elixir",
            Self::Gleam => "gleam",
            Self::Haskell => "haskell",
            Self::OCaml => "ocaml",
            Self::Scala => "scala",
            Self::Clojure => "clojure",
            Self::R => "r",
            Self::D => "d",
            Self::VLang => "vlang",
            Self::Crystal => "crystal",
            Self::Fortran => "fortran",
            Self::Cobol => "cobol",
            Self::Ada => "ada",
            Self::Solidity => "solidity",
            Self::Move => "move",
            Self::Wgsl => "wgsl",
            Self::Hlsl => "hlsl",
            Self::Glsl => "glsl",
            Self::Msl => "msl",
            Self::Cuda => "cuda",
            Self::Sql => "sql",
            Self::Wat => "wat",
            Self::Verilog => "verilog",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RosettaFn {
    pub(crate) name: String,
    pub(crate) params: Vec<String>,
    pub(crate) stmts: Vec<RosettaStmt>,
}

#[derive(Clone, Debug)]
pub(crate) enum RosettaStmt {
    Let {
        name: String,
        expr: String,
    },
    Assign {
        name: String,
        expr: String,
    },
    While {
        cond: String,
        body: Vec<RosettaStmt>,
    },
    If {
        cond: String,
        then_b: Vec<RosettaStmt>,
        else_b: Vec<RosettaStmt>,
    },
    Return(String),
}

fn clean_ident(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let id: String = t
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if id.is_empty() || id.chars().next()?.is_ascii_digit() {
        None
    } else {
        Some(id)
    }
}

fn normalize_expr(raw: &str) -> String {
    let mut s = raw.trim().trim_end_matches(';').trim().to_string();
    // Normalize Lua `~=` to `!=`, Lua `and`/`or` to `&&`/`||`
    s = s.replace("~=", "!=");
    s = s.replace(" and ", " && ");
    s = s.replace(" or ", " || ");
    // Strip trailing Rust/C integer suffixes like `i64`, `u64`, `LL` on numeric literals
    for suf in ["_i64", "i64", "u64", "LL"] {
        if let Some(pre) = s.strip_suffix(suf) {
            if pre.chars().last().is_some_and(|c| c.is_ascii_digit()) {
                s = pre.to_string();
            }
        }
    }
    s
}

fn parse_param_names(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let p = part.trim();
        if p.is_empty() || p == "void" || p == "self" {
            continue;
        }
        // Handle `x: i64` (Odin/Rust/BLD/TS/Zig/Python), `int64_t x` / `i64 x` (C/C++/Java/Go `x int64`)
        let candidate = if let Some((lhs, _)) = p.split_once(':') {
            lhs.trim().trim_start_matches("mut ").trim()
        } else {
            let toks: Vec<&str> = p.split_whitespace().collect();
            if toks.len() >= 2 {
                // In Go `x int64` vs C `int64_t x`: Go types end with int/int64/float64/bool/string
                let last = toks[toks.len() - 1];
                if matches!(
                    last,
                    "int" | "int64" | "int32" | "uint64" | "float64" | "f64" | "i64" | "bool"
                ) {
                    toks[0]
                } else {
                    last.trim_start_matches('*').trim_start_matches('&')
                }
            } else {
                p
            }
        };
        if let Some(id) = clean_ident(candidate) {
            out.push(id);
        }
    }
    out
}

fn is_skipped_fn_name(name: &str) -> bool {
    matches!(
        name,
        "main" | "if" | "while" | "for" | "switch" | "scale_comp3_cents"
    ) || name.ends_with("_sig")
        || name.ends_with("_descriptor")
        || name.starts_with("__")
}

fn try_parse_fn_header(line: &str) -> Option<(String, Vec<String>)> {
    let t = line.trim_start_matches('\u{feff}').trim();
    if t.starts_with("//") || t.starts_with("--") || t.starts_with('#') || t.is_empty() {
        return None;
    }
    // 1. Odin: `name :: proc(a: i64, b: i64) -> i64 {`
    if let Some((lhs, rhs)) = t.split_once("::") {
        let r = rhs.trim();
        if let Some(after_proc) = r.strip_prefix("proc") {
            let ap = after_proc.trim();
            if ap.starts_with('(') {
                let close = ap.find(')')?;
                let name = clean_ident(lhs)?;
                if is_skipped_fn_name(&name) {
                    return None;
                }
                return Some((name, parse_param_names(&ap[1..close])));
            }
        }
    }
    // 2. Lua / Luau / JS / TS: `[local|export] function name(a, b)`
    for kw in ["local function ", "export function ", "function "] {
        if let Some(rest) = t.strip_prefix(kw) {
            let open = rest.find('(')?;
            let close = rest[open..].find(')')? + open;
            let name = clean_ident(&rest[..open])?;
            if is_skipped_fn_name(&name) {
                return None;
            }
            return Some((name, parse_param_names(&rest[open + 1..close])));
        }
    }
    // 3. BuildLang / Rust / Zig / Gleam: `[pub] fn name(a: i64, ...)`
    for kw in ["pub fn ", "fn "] {
        if let Some(rest) = t.strip_prefix(kw) {
            let open = rest.find('(')?;
            let close = rest[open..].find(')')? + open;
            let name = clean_ident(&rest[..open])?;
            if is_skipped_fn_name(&name) {
                return None;
            }
            return Some((name, parse_param_names(&rest[open + 1..close])));
        }
    }
    // 4. Python / Ruby / Mojo / Bend: `def name(a, b):`
    if let Some(rest) = t.strip_prefix("def ") {
        let open = rest.find('(')?;
        let close = rest[open..].find(')')? + open;
        let name = clean_ident(&rest[..open])?;
        if is_skipped_fn_name(&name) {
            return None;
        }
        return Some((name, parse_param_names(&rest[open + 1..close])));
    }
    // 5. Go / Swift: `func name(a int64, ...)`
    if let Some(rest) = t.strip_prefix("func ") {
        let open = rest.find('(')?;
        let close = rest[open..].find(')')? + open;
        let name = clean_ident(&rest[..open])?;
        if is_skipped_fn_name(&name) {
            return None;
        }
        return Some((name, parse_param_names(&rest[open + 1..close])));
    }
    // 6. C / C++: `int64_t name(int64_t a, ...)` or `int name(...) {`
    if t.ends_with('{')
        && t.contains('(')
        && !t.starts_with("if")
        && !t.starts_with("while")
        && !t.starts_with("for")
    {
        let open = t.find('(')?;
        let close = t[open..].find(')')? + open;
        let before = t[..open].trim();
        let name_tok = before.split_whitespace().last()?;
        let name = clean_ident(name_tok)?;
        if !is_skipped_fn_name(&name) {
            return Some((name, parse_param_names(&t[open + 1..close])));
        }
    }
    None
}

fn parse_block_lines(
    lines: &[&str],
    idx: &mut usize,
    is_indent_lang: bool,
    base_indent: usize,
) -> Vec<RosettaStmt> {
    let mut stmts = Vec::new();
    let mut declared = std::collections::HashSet::<String>::new();
    while *idx < lines.len() {
        let raw = lines[*idx];
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with("--")
            || trimmed.starts_with('#')
        {
            *idx += 1;
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        if is_indent_lang && indent <= base_indent {
            break;
        }
        if matches!(trimmed, "}" | "end" | "else" | "} else {") || trimmed.starts_with("else") {
            break;
        }
        *idx += 1;

        // Return statement
        if let Some(ret_e) = trimmed.strip_prefix("return ") {
            stmts.push(RosettaStmt::Return(normalize_expr(ret_e)));
            continue;
        }
        // While loop (`while cond do` / `while cond {` / `while cond:` / Odin `for cond {`)
        let while_cond = trimmed.strip_prefix("while ").or_else(|| {
            let r = trimmed.strip_prefix("for ")?;
            if !r.contains(';') && !r.contains(" in ") && !r.contains('=') {
                Some(r)
            } else {
                None
            }
        });
        if let Some(wc) = while_cond {
            let cond_clean = wc
                .trim_end_matches('{')
                .trim_end_matches("do")
                .trim_end_matches(':')
                .trim();
            let cond = normalize_expr(cond_clean.trim_start_matches('(').trim_end_matches(')'));
            let body = parse_block_lines(lines, idx, is_indent_lang, indent);
            if *idx < lines.len() && matches!(lines[*idx].trim(), "}" | "end") {
                *idx += 1;
            }
            stmts.push(RosettaStmt::While { cond, body });
            continue;
        }
        // If / else block
        if let Some(ic) = trimmed.strip_prefix("if ") {
            let cond_clean = ic
                .trim_end_matches('{')
                .trim_end_matches("then")
                .trim_end_matches(':')
                .trim();
            let cond = normalize_expr(cond_clean.trim_start_matches('(').trim_end_matches(')'));
            let then_b = parse_block_lines(lines, idx, is_indent_lang, indent);
            let mut else_b = Vec::new();
            if *idx < lines.len() {
                let next_t = lines[*idx].trim();
                if matches!(next_t, "else" | "} else {" | "else:" | "else {") {
                    let else_indent = lines[*idx].len() - lines[*idx].trim_start().len();
                    *idx += 1;
                    else_b = parse_block_lines(lines, idx, is_indent_lang, else_indent);
                }
            }
            if *idx < lines.len() && matches!(lines[*idx].trim(), "}" | "end") {
                *idx += 1;
            }
            stmts.push(RosettaStmt::If {
                cond,
                then_b,
                else_b,
            });
            continue;
        }
        // Variable declaration (`local x = e`, `let mut x = e`, `var x = e`, Odin/Go `x := e`, C `int64_t x = e`)
        for kw in [
            "local ",
            "let mut ",
            "let ",
            "var ",
            "const ",
            "int64_t ",
            "long long ",
            "int ",
        ] {
            if let Some(rest) = trimmed.strip_prefix(kw) {
                if let Some((lhs, rhs)) = rest.split_once('=') {
                    let vname = lhs.split(':').next().unwrap_or(lhs).trim();
                    if let Some(id) = clean_ident(vname) {
                        declared.insert(id.clone());
                        stmts.push(RosettaStmt::Let {
                            name: id,
                            expr: normalize_expr(rhs),
                        });
                    }
                }
                break;
            }
        }
        if trimmed.contains(":=") {
            if let Some((lhs, rhs)) = trimmed.split_once(":=") {
                if let Some(id) = clean_ident(lhs) {
                    declared.insert(id.clone());
                    stmts.push(RosettaStmt::Let {
                        name: id,
                        expr: normalize_expr(rhs),
                    });
                }
            }
            continue;
        }
        // Compound assignment `x += e` / `x -= e` / `x *= e`
        for (cop, bop) in [("+=", "+"), ("-=", "-"), ("*=", "*")] {
            if let Some((lhs, rhs)) = trimmed.split_once(cop) {
                if let Some(id) = clean_ident(lhs) {
                    let e = normalize_expr(rhs);
                    stmts.push(RosettaStmt::Assign {
                        name: id.clone(),
                        expr: format!("{id} {bop} ({e})"),
                    });
                }
            }
        }
        // Plain assignment `x = e` or Odin/Python typed declaration `x: i64 = e`
        if !trimmed.starts_with("local ")
            && !trimmed.starts_with("let ")
            && !trimmed.starts_with("var ")
            && !trimmed.starts_with("const ")
            && !trimmed.starts_with("int")
            && !trimmed.contains("+=")
            && !trimmed.contains("-=")
            && !trimmed.contains("*=")
        {
            if let Some((lhs, rhs)) = trimmed.split_once('=') {
                if !lhs.ends_with('!')
                    && !lhs.ends_with('<')
                    && !lhs.ends_with('>')
                    && !lhs.ends_with(':')
                    && !rhs.starts_with('=')
                {
                    if let Some((vname, _ty)) = lhs.split_once(':') {
                        if let Some(id) = clean_ident(vname) {
                            declared.insert(id.clone());
                            stmts.push(RosettaStmt::Let {
                                name: id,
                                expr: normalize_expr(rhs),
                            });
                        }
                    } else if let Some(id) = clean_ident(lhs) {
                        if is_indent_lang && !declared.contains(&id) {
                            declared.insert(id.clone());
                            stmts.push(RosettaStmt::Let {
                                name: id,
                                expr: normalize_expr(rhs),
                            });
                        } else {
                            stmts.push(RosettaStmt::Assign {
                                name: id,
                                expr: normalize_expr(rhs),
                            });
                        }
                    }
                }
            }
        }
    }
    stmts
}

/// Lift structured numeric/control-flow functions from any source text into canonical `RosettaFn` ASTs.
pub(crate) fn extract_rosetta_fns(text: &str, lang: &str) -> Vec<RosettaFn> {
    let clean_text = text.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = clean_text.lines().collect();
    let is_indent = matches!(lang, "python" | "mojo" | "bend" | "nim");
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let raw_line = lines[i].trim_start_matches('\u{feff}');
        let base_indent = raw_line.len() - raw_line.trim_start().len();
        if let Some((name, params)) = try_parse_fn_header(raw_line) {
            let trimmed_hdr = raw_line.trim();
            // Handle single-line functions (`proc(...) -> i64 { return expr }` or `function f() return expr end`)
            if let Some(ret_pos) = trimmed_hdr.find("return ") {
                let after_ret = &trimmed_hdr[ret_pos + 7..];
                let body_expr = after_ret
                    .split("//")
                    .next()
                    .unwrap_or(after_ret)
                    .split("--")
                    .next()
                    .unwrap_or(after_ret)
                    .trim()
                    .trim_end_matches('}')
                    .trim_end_matches("end")
                    .trim();
                if !body_expr.is_empty() {
                    out.push(RosettaFn {
                        name,
                        params,
                        stmts: vec![RosettaStmt::Return(normalize_expr(body_expr))],
                    });
                }
                i += 1;
                continue;
            }
            i += 1;
            let stmts = parse_block_lines(&lines, &mut i, is_indent, base_indent);
            if i < lines.len() && matches!(lines[i].trim(), "}" | "end") {
                i += 1;
            }
            if !stmts.is_empty() && stmts.iter().any(|s| matches!(s, RosettaStmt::Return(_))) {
                out.push(RosettaFn {
                    name,
                    params,
                    stmts,
                });
            }
            continue;
        }
        i += 1;
    }
    out
}

// ============================================================================
// Built-in Deterministic AST Evaluator (for `--verify-parity` Differential Oracle)
// ============================================================================

fn eval_atom_or_expr(expr: &str, env: &std::collections::HashMap<String, i64>) -> Option<i64> {
    let s = expr.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('(') && s.ends_with(')') {
        let mut depth = 0i32;
        let mut wraps_all = true;
        for (k, ch) in s.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && k + 1 < s.len() {
                        wraps_all = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps_all {
            return eval_atom_or_expr(&s[1..s.len() - 1], env);
        }
    }
    // Lowest-to-highest precedence binary operator scan outside parens
    for ops in [
        &["||"][..],
        &["&&"][..],
        &["==", "!=", "<=", ">=", "<", ">"][..],
        &["+", "-"][..],
        &["*", "/", "%"][..],
    ] {
        let bytes = s.as_bytes();
        let mut depth = 0i32;
        let mut pos = s.len();
        while pos > 0 {
            pos -= 1;
            match bytes[pos] {
                b')' => depth += 1,
                b'(' => depth -= 1,
                _ if depth == 0 => {
                    for &op in ops {
                        if s[pos..].starts_with(op) {
                            // Avoid splitting unary minus or part of <= / >= / != / ==
                            if (op == "<" || op == ">") && s[pos..].starts_with(&format!("{op}=")) {
                                continue;
                            }
                            if (op == "+" || op == "-") && pos == 0 {
                                continue;
                            }
                            let lhs = s[..pos].trim();
                            let rhs = s[pos + op.len()..].trim();
                            if lhs.is_empty() || rhs.is_empty() {
                                continue;
                            }
                            let lv = eval_atom_or_expr(lhs, env)?;
                            let rv = eval_atom_or_expr(rhs, env)?;
                            return match op {
                                "||" => Some(i64::from(lv != 0 || rv != 0)),
                                "&&" => Some(i64::from(lv != 0 && rv != 0)),
                                "==" => Some(i64::from(lv == rv)),
                                "!=" => Some(i64::from(lv != rv)),
                                "<=" => Some(i64::from(lv <= rv)),
                                ">=" => Some(i64::from(lv >= rv)),
                                "<" => Some(i64::from(lv < rv)),
                                ">" => Some(i64::from(lv > rv)),
                                "+" => lv.checked_add(rv),
                                "-" => lv.checked_sub(rv),
                                "*" => lv.checked_mul(rv),
                                "/" => (rv != 0).then(|| lv / rv),
                                "%" => (rv != 0).then(|| lv % rv),
                                _ => None,
                            };
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(rest) = s.strip_prefix('-') {
        return eval_atom_or_expr(rest, env)?.checked_neg();
    }
    if let Ok(v) = s.parse::<i64>() {
        return Some(v);
    }
    env.get(s).copied()
}

fn exec_stmts(
    stmts: &[RosettaStmt],
    env: &mut std::collections::HashMap<String, i64>,
    fuel: &mut usize,
) -> Option<Option<i64>> {
    for st in stmts {
        if *fuel == 0 {
            return None;
        }
        *fuel -= 1;
        match st {
            RosettaStmt::Let { name, expr } | RosettaStmt::Assign { name, expr } => {
                let v = eval_atom_or_expr(expr, env)?;
                env.insert(name.clone(), v);
            }
            RosettaStmt::Return(expr) => {
                return Some(Some(eval_atom_or_expr(expr, env)?));
            }
            RosettaStmt::If {
                cond,
                then_b,
                else_b,
            } => {
                let cv = eval_atom_or_expr(cond, env)?;
                let branch = if cv != 0 { then_b } else { else_b };
                if let Some(ret) = exec_stmts(branch, env, fuel)? {
                    return Some(Some(ret));
                }
            }
            RosettaStmt::While { cond, body } => {
                while eval_atom_or_expr(cond, env)? != 0 {
                    if *fuel == 0 {
                        return None;
                    }
                    *fuel -= 1;
                    if let Some(ret) = exec_stmts(body, env, fuel)? {
                        return Some(Some(ret));
                    }
                }
            }
        }
    }
    Some(None)
}

/// Evaluate `RosettaFn` on deterministic integer arguments `(5, 3, 2, ...)` to pin cross-language parity.
pub(crate) fn eval_rosetta_fn_sample(f: &RosettaFn) -> Option<(Vec<i64>, i64)> {
    let args: Vec<i64> = (0..f.params.len()).map(|i| 6 - (i as i64 % 4)).collect();
    let mut env = std::collections::HashMap::new();
    for (p, &v) in f.params.iter().zip(args.iter()) {
        env.insert(p.clone(), v);
    }
    let mut fuel = 10_000usize;
    let res = exec_stmts(&f.stmts, &mut env, &mut fuel)??;
    Some((args, res))
}

/// Evaluate `RosettaFn` on caller-supplied arguments with explicit fuel diagnostics for `buildc prove`.
pub(crate) fn eval_rosetta_checked(
    f: &RosettaFn,
    args: &[i64],
    max_fuel: usize,
) -> Result<i64, &'static str> {
    let mut env = std::collections::HashMap::new();
    for (i, p) in f.params.iter().enumerate() {
        env.insert(p.clone(), args.get(i).copied().unwrap_or(0));
    }
    let mut fuel = max_fuel;
    match exec_stmts(&f.stmts, &mut env, &mut fuel) {
        Some(Some(val)) => Ok(val),
        Some(None) => Err("missing_return"),
        None => {
            if fuel == 0 {
                Err("fuel_exhausted")
            } else {
                Err("arith_or_unbound_fault")
            }
        }
    }
}

// ============================================================================
// Idiomatic Target-Language Function Body Emitter (`Lua`, `Odin`, `BuildLang`, `Rust`, `C`, ...)
// ============================================================================

fn target_expr(e: &str, lang: EmitLang) -> String {
    match lang {
        EmitLang::Lua | EmitLang::Luau => e
            .replace("!=", "~=")
            .replace("&&", "and")
            .replace("||", "or"),
        EmitLang::Python | EmitLang::Mojo => e.replace("&&", "and").replace("||", "or"),
        _ => e.to_string(),
    }
}

fn emit_stmts_c_family(stmts: &[RosettaStmt], lang: EmitLang, pad: &str, out: &mut String) {
    for st in stmts {
        match st {
            RosettaStmt::Let { name, expr } => {
                let ex = target_expr(expr, lang);
                match lang {
                    EmitLang::Odin => out.push_str(&format!("{pad}{name}: i64 = {ex}\n")),
                    EmitLang::Go => out.push_str(&format!("{pad}{name} := int64({ex})\n")),
                    EmitLang::BuildLang | EmitLang::Rust => {
                        out.push_str(&format!("{pad}let mut {name}: i64 = {ex};\n"));
                    }
                    EmitLang::Zig => out.push_str(&format!("{pad}var {name}: i64 = {ex};\n")),
                    EmitLang::JavaScript => out.push_str(&format!("{pad}let {name} = {ex};\n")),
                    EmitLang::TypeScript => {
                        out.push_str(&format!("{pad}let {name}: number = {ex};\n"));
                    }
                    EmitLang::Swift | EmitLang::Kotlin => {
                        out.push_str(&format!("{pad}var {name}: Int64 = {ex}\n"));
                    }
                    _ => out.push_str(&format!("{pad}int64_t {name} = {ex};\n")),
                }
            }
            RosettaStmt::Assign { name, expr } => {
                let ex = target_expr(expr, lang);
                let semi = if matches!(
                    lang,
                    EmitLang::Odin | EmitLang::Go | EmitLang::Swift | EmitLang::Kotlin
                ) {
                    ""
                } else {
                    ";"
                };
                out.push_str(&format!("{pad}{name} = {ex}{semi}\n"));
            }
            RosettaStmt::Return(expr) => {
                let ex = target_expr(expr, lang);
                let semi = if matches!(
                    lang,
                    EmitLang::Odin | EmitLang::Go | EmitLang::Swift | EmitLang::Kotlin
                ) {
                    ""
                } else {
                    ";"
                };
                out.push_str(&format!("{pad}return {ex}{semi}\n"));
            }
            RosettaStmt::While { cond, body } => {
                let cx = target_expr(cond, lang);
                match lang {
                    EmitLang::Odin | EmitLang::Go => out.push_str(&format!("{pad}for {cx} {{\n")),
                    EmitLang::BuildLang | EmitLang::Rust | EmitLang::Swift => {
                        out.push_str(&format!("{pad}while {cx} {{\n"));
                    }
                    _ => out.push_str(&format!("{pad}while ({cx}) {{\n")),
                }
                emit_stmts_c_family(body, lang, &format!("{pad}    "), out);
                out.push_str(&format!("{pad}}}\n"));
            }
            RosettaStmt::If {
                cond,
                then_b,
                else_b,
            } => {
                let cx = target_expr(cond, lang);
                match lang {
                    EmitLang::Odin
                    | EmitLang::Go
                    | EmitLang::BuildLang
                    | EmitLang::Rust
                    | EmitLang::Swift => {
                        out.push_str(&format!("{pad}if {cx} {{\n"));
                    }
                    _ => out.push_str(&format!("{pad}if ({cx}) {{\n")),
                }
                emit_stmts_c_family(then_b, lang, &format!("{pad}    "), out);
                if !else_b.is_empty() {
                    out.push_str(&format!("{pad}}} else {{\n"));
                    emit_stmts_c_family(else_b, lang, &format!("{pad}    "), out);
                }
                out.push_str(&format!("{pad}}}\n"));
            }
        }
    }
}

fn emit_stmts_lua_ruby_jl(stmts: &[RosettaStmt], lang: EmitLang, pad: &str, out: &mut String) {
    for st in stmts {
        match st {
            RosettaStmt::Let { name, expr } => {
                let ex = target_expr(expr, lang);
                if matches!(lang, EmitLang::Lua | EmitLang::Luau) {
                    out.push_str(&format!("{pad}local {name} = {ex}\n"));
                } else {
                    out.push_str(&format!("{pad}{name} = {ex}\n"));
                }
            }
            RosettaStmt::Assign { name, expr } => {
                out.push_str(&format!("{pad}{name} = {}\n", target_expr(expr, lang)));
            }
            RosettaStmt::Return(expr) => {
                out.push_str(&format!("{pad}return {}\n", target_expr(expr, lang)));
            }
            RosettaStmt::While { cond, body } => {
                let cx = target_expr(cond, lang);
                if matches!(lang, EmitLang::Lua | EmitLang::Luau) {
                    out.push_str(&format!("{pad}while {cx} do\n"));
                } else {
                    out.push_str(&format!("{pad}while {cx}\n"));
                }
                emit_stmts_lua_ruby_jl(body, lang, &format!("{pad}    "), out);
                out.push_str(&format!("{pad}end\n"));
            }
            RosettaStmt::If {
                cond,
                then_b,
                else_b,
            } => {
                let cx = target_expr(cond, lang);
                if matches!(lang, EmitLang::Lua | EmitLang::Luau) {
                    out.push_str(&format!("{pad}if {cx} then\n"));
                } else {
                    out.push_str(&format!("{pad}if {cx}\n"));
                }
                emit_stmts_lua_ruby_jl(then_b, lang, &format!("{pad}    "), out);
                if !else_b.is_empty() {
                    out.push_str(&format!("{pad}else\n"));
                    emit_stmts_lua_ruby_jl(else_b, lang, &format!("{pad}    "), out);
                }
                out.push_str(&format!("{pad}end\n"));
            }
        }
    }
}

fn emit_stmts_indent(stmts: &[RosettaStmt], lang: EmitLang, pad: &str, out: &mut String) {
    for st in stmts {
        match st {
            RosettaStmt::Let { name, expr } => {
                let ex = target_expr(expr, lang);
                if lang == EmitLang::Nim {
                    out.push_str(&format!("{pad}var {name}: int64 = {ex}\n"));
                } else {
                    out.push_str(&format!("{pad}{name} = {ex}\n"));
                }
            }
            RosettaStmt::Assign { name, expr } => {
                out.push_str(&format!("{pad}{name} = {}\n", target_expr(expr, lang)));
            }
            RosettaStmt::Return(expr) => {
                out.push_str(&format!("{pad}return {}\n", target_expr(expr, lang)));
            }
            RosettaStmt::While { cond, body } => {
                out.push_str(&format!("{pad}while {}:\n", target_expr(cond, lang)));
                emit_stmts_indent(body, lang, &format!("{pad}    "), out);
            }
            RosettaStmt::If {
                cond,
                then_b,
                else_b,
            } => {
                out.push_str(&format!("{pad}if {}:\n", target_expr(cond, lang)));
                emit_stmts_indent(then_b, lang, &format!("{pad}    "), out);
                if !else_b.is_empty() {
                    out.push_str(&format!("{pad}else:\n"));
                    emit_stmts_indent(else_b, lang, &format!("{pad}    "), out);
                }
            }
        }
    }
}

/// Emit a lifted `RosettaFn` into idiomatic target source code when supported as a direct statement body.
pub(crate) fn emit_rosetta_fn(f: &RosettaFn, lang: EmitLang) -> Option<String> {
    let mut out = String::new();
    match lang {
        EmitLang::Lua | EmitLang::Luau => {
            out.push_str(&format!("function {}({})\n", f.name, f.params.join(", ")));
            emit_stmts_lua_ruby_jl(&f.stmts, lang, "    ", &mut out);
            out.push_str("end\n");
            Some(out)
        }
        EmitLang::Odin => {
            let ps: Vec<String> = f.params.iter().map(|p| format!("{p}: i64")).collect();
            out.push_str(&format!(
                "{} :: proc({}) -> i64 {{\n",
                f.name,
                ps.join(", ")
            ));
            emit_stmts_c_family(&f.stmts, lang, "    ", &mut out);
            out.push_str("}\n");
            Some(out)
        }
        EmitLang::BuildLang => {
            let ps: Vec<String> = f.params.iter().map(|p| format!("{p}: i64")).collect();
            out.push_str(&format!("fn {}({}) -> i64 {{\n", f.name, ps.join(", ")));
            emit_stmts_c_family(&f.stmts, lang, "    ", &mut out);
            out.push_str("}\n");
            Some(out)
        }
        EmitLang::Rust => {
            let ps: Vec<String> = f.params.iter().map(|p| format!("{p}: i64")).collect();
            out.push_str(&format!("pub fn {}({}) -> i64 {{\n", f.name, ps.join(", ")));
            emit_stmts_c_family(&f.stmts, lang, "    ", &mut out);
            out.push_str("}\n");
            Some(out)
        }
        EmitLang::C | EmitLang::Cpp | EmitLang::Cuda | EmitLang::D => {
            let ps: Vec<String> = if f.params.is_empty() {
                vec!["void".to_string()]
            } else {
                f.params.iter().map(|p| format!("int64_t {p}")).collect()
            };
            out.push_str(&format!("int64_t {}({}) {{\n", f.name, ps.join(", ")));
            emit_stmts_c_family(&f.stmts, lang, "    ", &mut out);
            out.push_str("}\n");
            Some(out)
        }
        EmitLang::Zig => {
            let ps: Vec<String> = f.params.iter().map(|p| format!("{p}: i64")).collect();
            out.push_str(&format!("pub fn {}({}) i64 {{\n", f.name, ps.join(", ")));
            emit_stmts_c_family(&f.stmts, lang, "    ", &mut out);
            out.push_str("}\n");
            Some(out)
        }
        EmitLang::Go => {
            let ps: Vec<String> = f.params.iter().map(|p| format!("{p} int64")).collect();
            out.push_str(&format!("func {}({}) int64 {{\n", f.name, ps.join(", ")));
            emit_stmts_c_family(&f.stmts, lang, "    ", &mut out);
            out.push_str("}\n");
            Some(out)
        }
        EmitLang::JavaScript => {
            out.push_str(&format!(
                "export function {}({}) {{\n",
                f.name,
                f.params.join(", ")
            ));
            emit_stmts_c_family(&f.stmts, lang, "    ", &mut out);
            out.push_str("}\n");
            Some(out)
        }
        EmitLang::TypeScript => {
            let ps: Vec<String> = f.params.iter().map(|p| format!("{p}: number")).collect();
            out.push_str(&format!(
                "export function {}({}): number {{\n",
                f.name,
                ps.join(", ")
            ));
            emit_stmts_c_family(&f.stmts, lang, "    ", &mut out);
            out.push_str("}\n");
            Some(out)
        }
        EmitLang::Python | EmitLang::Mojo => {
            out.push_str(&format!("def {}({}):\n", f.name, f.params.join(", ")));
            emit_stmts_indent(&f.stmts, lang, "    ", &mut out);
            Some(out)
        }
        EmitLang::Nim => {
            let ps: Vec<String> = f.params.iter().map(|p| format!("{p}: int64")).collect();
            out.push_str(&format!("proc {}*({}): int64 =\n", f.name, ps.join(", ")));
            emit_stmts_indent(&f.stmts, lang, "    ", &mut out);
            Some(out)
        }
        EmitLang::Julia | EmitLang::Ruby => {
            let kw = if lang == EmitLang::Julia {
                "function"
            } else {
                "def"
            };
            out.push_str(&format!("{kw} {}({})\n", f.name, f.params.join(", ")));
            emit_stmts_lua_ruby_jl(&f.stmts, lang, "    ", &mut out);
            out.push_str("end\n");
            Some(out)
        }
        _ => None,
    }
}
