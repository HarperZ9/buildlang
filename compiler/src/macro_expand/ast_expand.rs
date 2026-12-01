// ===============================================================================
// BUILDLANG MACRO EXPANSION - AST DECLARATIVE MACRO EXPANDER
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! Source-aware declarative (`macro_rules!`) AST expansion pass.
//!
//! Collects `macro_rules!` definitions from a parsed module and expands
//! invocations in item, statement, expression, and built-in macro token-tree
//! positions (such as `println!("{}", sq!(3))`).

use std::collections::HashMap;

use crate::ast;
use crate::lexer::{Delimiter, SourceFile, Span, Token, TokenKind};
use crate::parser::Parser;

use super::{MetaVarKind, RepetitionKind};

const MAX_EXPANSION_DEPTH: usize = 64;

#[derive(Debug, Clone)]
enum Tree {
    Tok(Token),
    Group {
        delimiter: Delimiter,
        open_span: Span,
        close_span: Span,
        trees: Vec<Tree>,
    },
}

#[derive(Debug, Clone)]
enum PatElem {
    Literal {
        kind: TokenKind,
        text: String,
    },
    MetaVar {
        name: String,
        kind: MetaVarKind,
    },
    Group {
        delimiter: Delimiter,
        elems: Vec<PatElem>,
    },
    Rep {
        elems: Vec<PatElem>,
        sep: Option<(TokenKind, String)>,
        kind: RepetitionKind,
    },
}

#[derive(Debug, Clone)]
enum TmplElem {
    Tok(Token),
    MetaVar(String),
    Group {
        delimiter: Delimiter,
        open_span: Span,
        close_span: Span,
        elems: Vec<TmplElem>,
    },
    Rep {
        elems: Vec<TmplElem>,
        sep: Option<Token>,
    },
}

#[derive(Debug, Clone)]
struct CompiledRule {
    pattern: Vec<PatElem>,
    template: Vec<TmplElem>,
}

#[derive(Debug, Clone)]
enum MatchVal {
    Single {
        tokens: Vec<Token>,
        is_expr: bool,
    },
    Repeated(Vec<MatchVal>),
}

type MatchEnv = HashMap<String, MatchVal>;

/// Expand all `macro_rules!` invocations in `module` in place.
///
/// Leaves `ItemKind::MacroRules` items in place so symbol indexing and AST
/// inspection still see the definitions. Fast-paths to a no-op when the module
/// defines no `macro_rules!`.
pub fn expand_module_macros(source: &SourceFile, module: &mut ast::Module) {
    let mut macros: HashMap<String, Vec<CompiledRule>> = HashMap::new();
    collect_macros_from_items(source, &module.items, &mut macros);
    if macros.is_empty() {
        return;
    }
    let mut expander = AstMacroExpander { source, macros };
    expander.expand_items(&mut module.items, 0);
}

fn collect_macros_from_items(
    source: &SourceFile,
    items: &[ast::Item],
    out: &mut HashMap<String, Vec<CompiledRule>>,
) {
    for item in items {
        match &item.kind {
            ast::ItemKind::MacroRules(m) => {
                let mut compiled = Vec::new();
                for rule in &m.rules {
                    if let Some(cr) = compile_rule(source, rule) {
                        compiled.push(cr);
                    }
                }
                if !compiled.is_empty() {
                    out.insert(m.name.name.to_string(), compiled);
                }
            }
            ast::ItemKind::Mod(m) => {
                if let Some(content) = &m.content {
                    collect_macros_from_items(source, &content.items, out);
                }
            }
            _ => {}
        }
    }
}

fn ast_trees_to_tokens(trees: &[ast::TokenTree], out: &mut Vec<Token>) {
    for tt in trees {
        match tt {
            ast::TokenTree::Token(tok) => out.push(tok.clone()),
            ast::TokenTree::Delimited {
                delimiter,
                tokens,
                span,
            } => {
                out.push(Token {
                    kind: TokenKind::OpenDelim(*delimiter),
                    span: *span,
                });
                ast_trees_to_tokens(tokens, out);
                out.push(Token {
                    kind: TokenKind::CloseDelim(*delimiter),
                    span: *span,
                });
            }
        }
    }
}

fn tokens_to_nested(tokens: &[Token]) -> Vec<Tree> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i].kind {
            TokenKind::Eof => i += 1,
            TokenKind::OpenDelim(delim) => {
                let open_span = tokens[i].span;
                i += 1;
                let start = i;
                let mut depth = 1usize;
                while i < tokens.len() && depth > 0 {
                    match tokens[i].kind {
                        TokenKind::OpenDelim(d) if d == delim => depth += 1,
                        TokenKind::CloseDelim(d) if d == delim => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
                let inner = tokens_to_nested(&tokens[start..i]);
                let close_span = if i < tokens.len() {
                    let sp = tokens[i].span;
                    i += 1;
                    sp
                } else {
                    open_span
                };
                out.push(Tree::Group {
                    delimiter: delim,
                    open_span,
                    close_span,
                    trees: inner,
                });
            }
            TokenKind::CloseDelim(_) => i += 1,
            _ => {
                out.push(Tree::Tok(tokens[i].clone()));
                i += 1;
            }
        }
    }
    out
}

fn flatten_trees(trees: &[Tree], out: &mut Vec<Token>) {
    for t in trees {
        match t {
            Tree::Tok(tok) => out.push(tok.clone()),
            Tree::Group {
                delimiter,
                open_span,
                close_span,
                trees,
            } => {
                out.push(Token {
                    kind: TokenKind::OpenDelim(*delimiter),
                    span: *open_span,
                });
                flatten_trees(trees, out);
                out.push(Token {
                    kind: TokenKind::CloseDelim(*delimiter),
                    span: *close_span,
                });
            }
        }
    }
}

fn compile_rule(source: &SourceFile, rule: &ast::MacroRule) -> Option<CompiledRule> {
    let mut pat_toks = Vec::new();
    ast_trees_to_tokens(&rule.pattern, &mut pat_toks);
    let pat_nested = tokens_to_nested(&pat_toks);
    let pattern = parse_pat_elems(source, &pat_nested)?;

    let mut body_toks = Vec::new();
    ast_trees_to_tokens(&rule.body, &mut body_toks);
    let body_nested = tokens_to_nested(&body_toks);
    let template = parse_tmpl_elems(source, &body_nested)?;

    Some(CompiledRule { pattern, template })
}

fn parse_pat_elems(source: &SourceFile, trees: &[Tree]) -> Option<Vec<PatElem>> {
    let mut elems = Vec::new();
    let mut i = 0;
    while i < trees.len() {
        match &trees[i] {
            Tree::Tok(t) if t.kind == TokenKind::Dollar => {
                if i + 1 >= trees.len() {
                    return None;
                }
                match &trees[i + 1] {
                    Tree::Group {
                        delimiter: Delimiter::Paren,
                        trees: inner,
                        ..
                    } => {
                        let inner_elems = parse_pat_elems(source, inner)?;
                        i += 2;
                        let mut sep = None;
                        let rep_kind = match trees.get(i) {
                            Some(Tree::Tok(rt)) => match rt.kind {
                                TokenKind::Star => {
                                    i += 1;
                                    RepetitionKind::ZeroOrMore
                                }
                                TokenKind::Plus => {
                                    i += 1;
                                    RepetitionKind::OneOrMore
                                }
                                TokenKind::Question => {
                                    i += 1;
                                    RepetitionKind::ZeroOrOne
                                }
                                _ => {
                                    sep = Some((
                                        rt.kind.clone(),
                                        source.slice(rt.span).to_string(),
                                    ));
                                    i += 1;
                                    match trees.get(i) {
                                        Some(Tree::Tok(rt2)) => match rt2.kind {
                                            TokenKind::Star => {
                                                i += 1;
                                                RepetitionKind::ZeroOrMore
                                            }
                                            TokenKind::Plus => {
                                                i += 1;
                                                RepetitionKind::OneOrMore
                                            }
                                            TokenKind::Question => {
                                                i += 1;
                                                RepetitionKind::ZeroOrOne
                                            }
                                            _ => return None,
                                        },
                                        _ => return None,
                                    }
                                }
                            },
                            _ => return None,
                        };
                        elems.push(PatElem::Rep {
                            elems: inner_elems,
                            sep,
                            kind: rep_kind,
                        });
                    }
                    Tree::Tok(name_tok) => {
                        let name = source.slice(name_tok.span).to_string();
                        if !matches!(
                            trees.get(i + 2),
                            Some(Tree::Tok(c)) if c.kind == TokenKind::Colon
                        ) {
                            return None;
                        }
                        let Some(Tree::Tok(kind_tok)) = trees.get(i + 3) else {
                            return None;
                        };
                        let kind_str = source.slice(kind_tok.span);
                        let kind = MetaVarKind::from_str(kind_str)?;
                        elems.push(PatElem::MetaVar { name, kind });
                        i += 4;
                    }
                    _ => return None,
                }
            }
            Tree::Group {
                delimiter,
                trees: inner,
                ..
            } => {
                let inner_elems = parse_pat_elems(source, inner)?;
                elems.push(PatElem::Group {
                    delimiter: *delimiter,
                    elems: inner_elems,
                });
                i += 1;
            }
            Tree::Tok(t) => {
                elems.push(PatElem::Literal {
                    kind: t.kind.clone(),
                    text: source.slice(t.span).to_string(),
                });
                i += 1;
            }
        }
    }
    Some(elems)
}

fn parse_tmpl_elems(source: &SourceFile, trees: &[Tree]) -> Option<Vec<TmplElem>> {
    let mut elems = Vec::new();
    let mut i = 0;
    while i < trees.len() {
        match &trees[i] {
            Tree::Tok(t) if t.kind == TokenKind::Dollar => {
                if i + 1 >= trees.len() {
                    elems.push(TmplElem::Tok(t.clone()));
                    i += 1;
                    continue;
                }
                match &trees[i + 1] {
                    Tree::Group {
                        delimiter: Delimiter::Paren,
                        trees: inner,
                        ..
                    } => {
                        let inner_elems = parse_tmpl_elems(source, inner)?;
                        i += 2;
                        let mut sep = None;
                        match trees.get(i) {
                            Some(Tree::Tok(rt))
                                if matches!(
                                    rt.kind,
                                    TokenKind::Star | TokenKind::Plus | TokenKind::Question
                                ) =>
                            {
                                i += 1;
                            }
                            Some(Tree::Tok(sep_tok)) => {
                                sep = Some(sep_tok.clone());
                                i += 1;
                                if matches!(
                                    trees.get(i),
                                    Some(Tree::Tok(rt2))
                                        if matches!(
                                            rt2.kind,
                                            TokenKind::Star | TokenKind::Plus | TokenKind::Question
                                        )
                                ) {
                                    i += 1;
                                } else {
                                    return None;
                                }
                            }
                            _ => return None,
                        }
                        elems.push(TmplElem::Rep {
                            elems: inner_elems,
                            sep,
                        });
                    }
                    Tree::Tok(name_tok)
                        if matches!(
                            name_tok.kind,
                            TokenKind::Ident | TokenKind::RawIdent | TokenKind::Keyword(_)
                        ) =>
                    {
                        let name = source.slice(name_tok.span).to_string();
                        elems.push(TmplElem::MetaVar(name));
                        i += 2;
                    }
                    _ => {
                        elems.push(TmplElem::Tok(t.clone()));
                        i += 1;
                    }
                }
            }
            Tree::Group {
                delimiter,
                open_span,
                close_span,
                trees: inner,
            } => {
                let inner_elems = parse_tmpl_elems(source, inner)?;
                elems.push(TmplElem::Group {
                    delimiter: *delimiter,
                    open_span: *open_span,
                    close_span: *close_span,
                    elems: inner_elems,
                });
                i += 1;
            }
            Tree::Tok(t) => {
                elems.push(TmplElem::Tok(t.clone()));
                i += 1;
            }
        }
    }
    Some(elems)
}

fn tok_matches_lit(source: &SourceFile, tok: &Token, kind: &TokenKind, text: &str) -> bool {
    if &tok.kind != kind {
        return false;
    }
    match kind {
        TokenKind::Ident | TokenKind::RawIdent | TokenKind::Literal { .. } => {
            source.slice(tok.span) == text
        }
        _ => true,
    }
}

fn match_rule(source: &SourceFile, rule: &CompiledRule, input: &[Tree]) -> Option<MatchEnv> {
    let mut env = MatchEnv::new();
    let end = match_elems(source, &rule.pattern, input, 0, &mut env)?;
    if end == input.len() {
        Some(env)
    } else {
        None
    }
}

fn match_elems(
    source: &SourceFile,
    elems: &[PatElem],
    input: &[Tree],
    mut pos: usize,
    env: &mut MatchEnv,
) -> Option<usize> {
    for (idx, elem) in elems.iter().enumerate() {
        let next_elem = elems.get(idx + 1);
        match elem {
            PatElem::Literal { kind, text } => {
                let Tree::Tok(tok) = input.get(pos)? else {
                    return None;
                };
                if !tok_matches_lit(source, tok, kind, text) {
                    return None;
                }
                pos += 1;
            }
            PatElem::Group {
                delimiter,
                elems: sub,
            } => {
                let Tree::Group {
                    delimiter: d,
                    trees,
                    ..
                } = input.get(pos)?
                else {
                    return None;
                };
                if d != delimiter {
                    return None;
                }
                let sub_end = match_elems(source, sub, trees, 0, env)?;
                if sub_end != trees.len() {
                    return None;
                }
                pos += 1;
            }
            PatElem::MetaVar { name, kind } => {
                let (new_pos, val) = match_metavar(source, *kind, next_elem, input, pos)?;
                env.insert(name.clone(), val);
                pos = new_pos;
            }
            PatElem::Rep {
                elems: sub,
                sep,
                kind,
            } => {
                let mut grouped: HashMap<String, Vec<MatchVal>> = HashMap::new();
                collect_pat_var_names(sub, &mut grouped);
                let mut count = 0usize;
                loop {
                    if *kind == RepetitionKind::ZeroOrOne && count >= 1 {
                        break;
                    }
                    let mut iter_env = MatchEnv::new();
                    let Some(next_pos) = match_elems(source, sub, input, pos, &mut iter_env) else {
                        break;
                    };
                    if next_pos == pos {
                        break;
                    }
                    pos = next_pos;
                    count += 1;
                    for (k, v) in iter_env {
                        grouped.entry(k).or_default().push(v);
                    }
                    if let Some((sep_kind, sep_text)) = sep {
                        if let Some(Tree::Tok(t)) = input.get(pos) {
                            if tok_matches_lit(source, t, sep_kind, sep_text) {
                                pos += 1;
                                continue;
                            }
                        }
                        break;
                    }
                }
                if *kind == RepetitionKind::OneOrMore && count == 0 {
                    return None;
                }
                for (k, vals) in grouped {
                    env.insert(k, MatchVal::Repeated(vals));
                }
            }
        }
    }
    Some(pos)
}

fn collect_pat_var_names(elems: &[PatElem], out: &mut HashMap<String, Vec<MatchVal>>) {
    for e in elems {
        match e {
            PatElem::MetaVar { name, .. } => {
                out.entry(name.clone()).or_default();
            }
            PatElem::Group { elems, .. } | PatElem::Rep { elems, .. } => {
                collect_pat_var_names(elems, out);
            }
            PatElem::Literal { .. } => {}
        }
    }
}

fn match_metavar(
    source: &SourceFile,
    kind: MetaVarKind,
    next_elem: Option<&PatElem>,
    input: &[Tree],
    pos: usize,
) -> Option<(usize, MatchVal)> {
    if pos >= input.len() {
        return None;
    }
    match kind {
        MetaVarKind::TokenTree => {
            let mut toks = Vec::new();
            flatten_trees(&input[pos..pos + 1], &mut toks);
            Some((
                pos + 1,
                MatchVal::Single {
                    tokens: toks,
                    is_expr: false,
                },
            ))
        }
        MetaVarKind::Ident => {
            let Tree::Tok(t) = &input[pos] else {
                return None;
            };
            if !matches!(
                t.kind,
                TokenKind::Ident | TokenKind::RawIdent | TokenKind::Keyword(_)
            ) {
                return None;
            }
            Some((
                pos + 1,
                MatchVal::Single {
                    tokens: vec![t.clone()],
                    is_expr: false,
                },
            ))
        }
        MetaVarKind::Literal => match &input[pos] {
            Tree::Tok(t) if matches!(t.kind, TokenKind::Literal { .. }) => Some((
                pos + 1,
                MatchVal::Single {
                    tokens: vec![t.clone()],
                    is_expr: false,
                },
            )),
            Tree::Tok(minus) if minus.kind == TokenKind::Minus => {
                if let Some(Tree::Tok(lit)) = input.get(pos + 1) {
                    if matches!(lit.kind, TokenKind::Literal { .. }) {
                        return Some((
                            pos + 2,
                            MatchVal::Single {
                                tokens: vec![minus.clone(), lit.clone()],
                                is_expr: false,
                            },
                        ));
                    }
                }
                None
            }
            _ => None,
        },
        MetaVarKind::Block => {
            if matches!(
                &input[pos],
                Tree::Group {
                    delimiter: Delimiter::Brace,
                    ..
                }
            ) {
                let mut toks = Vec::new();
                flatten_trees(&input[pos..pos + 1], &mut toks);
                Some((
                    pos + 1,
                    MatchVal::Single {
                        tokens: toks,
                        is_expr: false,
                    },
                ))
            } else {
                None
            }
        }
        _ => {
            let start = pos;
            let mut cur = pos;
            while cur < input.len() {
                if cur > start {
                    if let Some(PatElem::Literal {
                        kind: lk,
                        text: lt,
                    }) = next_elem
                    {
                        if let Tree::Tok(t) = &input[cur] {
                            if tok_matches_lit(source, t, lk, lt) {
                                break;
                            }
                        }
                    }
                    if let Tree::Tok(t) = &input[cur] {
                        let stop = match kind {
                            MetaVarKind::Expr | MetaVarKind::Stmt => matches!(
                                t.kind,
                                TokenKind::Comma | TokenKind::Semi | TokenKind::FatArrow
                            ),
                            MetaVarKind::Type | MetaVarKind::Path => matches!(
                                t.kind,
                                TokenKind::Comma
                                    | TokenKind::Semi
                                    | TokenKind::Eq
                                    | TokenKind::FatArrow
                            ),
                            MetaVarKind::Pat => matches!(
                                t.kind,
                                TokenKind::Eq
                                    | TokenKind::FatArrow
                                    | TokenKind::Comma
                                    | TokenKind::Semi
                            ),
                            _ => matches!(t.kind, TokenKind::Comma | TokenKind::Semi),
                        };
                        if stop {
                            break;
                        }
                    }
                }
                cur += 1;
            }
            if cur == start {
                return None;
            }
            let mut toks = Vec::new();
            flatten_trees(&input[start..cur], &mut toks);
            Some((
                cur,
                MatchVal::Single {
                    tokens: toks,
                    is_expr: kind == MetaVarKind::Expr,
                },
            ))
        }
    }
}

fn expand_template(elems: &[TmplElem], env: &MatchEnv, out: &mut Vec<Token>) -> Option<()> {
    for elem in elems {
        match elem {
            TmplElem::Tok(t) => out.push(t.clone()),
            TmplElem::MetaVar(name) => {
                let MatchVal::Single { tokens, is_expr } = env.get(name)? else {
                    return None;
                };
                let needs_parens = *is_expr && tokens.len() > 1 && !is_already_grouped(tokens);
                if needs_parens {
                    let sp = tokens.first().map(|t| t.span).unwrap_or_else(Span::dummy);
                    out.push(Token {
                        kind: TokenKind::OpenDelim(Delimiter::Paren),
                        span: sp,
                    });
                    out.extend(tokens.iter().cloned());
                    out.push(Token {
                        kind: TokenKind::CloseDelim(Delimiter::Paren),
                        span: sp,
                    });
                } else {
                    out.extend(tokens.iter().cloned());
                }
            }
            TmplElem::Group {
                delimiter,
                open_span,
                close_span,
                elems: sub,
            } => {
                out.push(Token {
                    kind: TokenKind::OpenDelim(*delimiter),
                    span: *open_span,
                });
                expand_template(sub, env, out)?;
                out.push(Token {
                    kind: TokenKind::CloseDelim(*delimiter),
                    span: *close_span,
                });
            }
            TmplElem::Rep { elems: sub, sep } => {
                let count = find_rep_len(sub, env).unwrap_or(0);
                for idx in 0..count {
                    if idx > 0 {
                        if let Some(s) = sep {
                            out.push(s.clone());
                        }
                    }
                    let mut iter_env = MatchEnv::new();
                    for (k, v) in env {
                        match v {
                            MatchVal::Single { .. } => {
                                iter_env.insert(k.clone(), v.clone());
                            }
                            MatchVal::Repeated(vs) => {
                                if let Some(item) = vs.get(idx) {
                                    iter_env.insert(k.clone(), item.clone());
                                }
                            }
                        }
                    }
                    expand_template(sub, &iter_env, out)?;
                }
            }
        }
    }
    Some(())
}

fn is_already_grouped(tokens: &[Token]) -> bool {
    let (Some(first), Some(last)) = (tokens.first(), tokens.last()) else {
        return false;
    };
    let TokenKind::OpenDelim(d) = first.kind else {
        return false;
    };
    if last.kind != TokenKind::CloseDelim(d) {
        return false;
    }
    let mut depth = 0usize;
    for (i, t) in tokens.iter().enumerate() {
        if t.kind == TokenKind::OpenDelim(d) {
            depth += 1;
        } else if t.kind == TokenKind::CloseDelim(d) {
            depth -= 1;
            if depth == 0 && i + 1 < tokens.len() {
                return false;
            }
        }
    }
    depth == 0
}

fn find_rep_len(elems: &[TmplElem], env: &MatchEnv) -> Option<usize> {
    for e in elems {
        match e {
            TmplElem::MetaVar(name) => {
                if let Some(MatchVal::Repeated(v)) = env.get(name) {
                    return Some(v.len());
                }
            }
            TmplElem::Group { elems, .. } | TmplElem::Rep { elems, .. } => {
                if let Some(n) = find_rep_len(elems, env) {
                    return Some(n);
                }
            }
            TmplElem::Tok(_) => {}
        }
    }
    None
}

struct AstMacroExpander<'a> {
    source: &'a SourceFile,
    macros: HashMap<String, Vec<CompiledRule>>,
}

impl<'a> AstMacroExpander<'a> {
    fn try_expand_tokens(&self, name: &str, input_tokens: &[Token]) -> Option<Vec<Token>> {
        let rules = self.macros.get(name)?;
        let nested = tokens_to_nested(input_tokens);
        for rule in rules {
            if let Some(env) = match_rule(self.source, rule, &nested) {
                let mut out = Vec::new();
                if expand_template(&rule.template, &env, &mut out).is_some() {
                    return Some(out);
                }
            }
        }
        None
    }

    /// Expand user `macro_rules!` invocations embedded inside a token stream
    /// (e.g. `println!("{}", sq!(3))`).
    fn expand_token_stream(&self, tokens: &[Token], depth: usize) -> Vec<Token> {
        if depth >= MAX_EXPANSION_DEPTH {
            return tokens.to_vec();
        }
        let mut out = Vec::with_capacity(tokens.len());
        let mut i = 0;
        let mut changed = false;
        while i < tokens.len() {
            if matches!(tokens[i].kind, TokenKind::Ident | TokenKind::RawIdent)
                && matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokenKind::Not))
            {
                if let Some(TokenKind::OpenDelim(delim)) = tokens.get(i + 2).map(|t| &t.kind) {
                    let name = self.source.slice(tokens[i].span);
                    if self.macros.contains_key(name) {
                        // Collect tokens up to matching close delimiter.
                        let mut j = i + 3;
                        let mut d = 1usize;
                        while j < tokens.len() && d > 0 {
                            if tokens[j].kind == TokenKind::OpenDelim(*delim) {
                                d += 1;
                            } else if tokens[j].kind == TokenKind::CloseDelim(*delim) {
                                d -= 1;
                                if d == 0 {
                                    break;
                                }
                            }
                            j += 1;
                        }
                        if d == 0 {
                            let inner = self.expand_token_stream(&tokens[i + 3..j], depth + 1);
                            if let Some(expanded) = self.try_expand_tokens(name, &inner) {
                                let sp = tokens[i].span;
                                let wrap = expanded.len() > 1 && !is_already_grouped(&expanded);
                                if wrap {
                                    out.push(Token {
                                        kind: TokenKind::OpenDelim(Delimiter::Paren),
                                        span: sp,
                                    });
                                }
                                out.extend(expanded);
                                if wrap {
                                    out.push(Token {
                                        kind: TokenKind::CloseDelim(Delimiter::Paren),
                                        span: sp,
                                    });
                                }
                                i = j + 1;
                                changed = true;
                                continue;
                            }
                        }
                    }
                }
            }
            out.push(tokens[i].clone());
            i += 1;
        }
        if changed {
            self.expand_token_stream(&out, depth + 1)
        } else {
            out
        }
    }

    fn expand_ast_token_trees(&self, trees: &mut Vec<ast::TokenTree>, depth: usize) {
        let mut flat = Vec::new();
        ast_trees_to_tokens(trees, &mut flat);
        let expanded = self.expand_token_stream(&flat, depth);
        if expanded.len() != flat.len()
            || expanded
                .iter()
                .zip(flat.iter())
                .any(|(a, b)| a.kind != b.kind || a.span != b.span)
        {
            *trees = expanded.into_iter().map(ast::TokenTree::Token).collect();
        }
    }

    fn expand_items(&mut self, items: &mut Vec<ast::Item>, depth: usize) {
        if depth >= MAX_EXPANSION_DEPTH {
            return;
        }
        let mut new_items = Vec::with_capacity(items.len());
        for mut item in items.drain(..) {
            match &mut item.kind {
                ast::ItemKind::Macro(m) => {
                    if let Some(id) = &m.name {
                        if self.macros.contains_key(id.as_str()) {
                            let mut flat = Vec::new();
                            ast_trees_to_tokens(&m.body, &mut flat);
                            let pre = self.expand_token_stream(&flat, depth + 1);
                            if let Some(mut expanded) = self.try_expand_tokens(id.as_str(), &pre) {
                                expanded.push(Token {
                                    kind: TokenKind::Eof,
                                    span: item.span,
                                });
                                let mut sub_parser = Parser::new(self.source, expanded);
                                if let Ok(mut parsed) = sub_parser.parse_items_until_eof() {
                                    self.expand_items(&mut parsed, depth + 1);
                                    new_items.extend(parsed);
                                    continue;
                                }
                            }
                        }
                    }
                    new_items.push(item);
                }
                ast::ItemKind::Function(f) => {
                    if let Some(body) = &mut f.body {
                        self.expand_block(body, depth);
                    }
                    new_items.push(item);
                }
                ast::ItemKind::Impl(imp) => {
                    for imp_item in &mut imp.items {
                        match &mut imp_item.kind {
                            ast::ImplItemKind::Function(f) => {
                                if let Some(body) = &mut f.body {
                                    self.expand_block(body, depth);
                                }
                            }
                            ast::ImplItemKind::Const { value, .. } => {
                                self.expand_expr(value, depth);
                            }
                            _ => {}
                        }
                    }
                    new_items.push(item);
                }
                ast::ItemKind::Trait(t) => {
                    for ti in &mut t.items {
                        if let ast::TraitItemKind::Function(f) = &mut ti.kind {
                            if let Some(body) = &mut f.body {
                                self.expand_block(body, depth);
                            }
                        }
                    }
                    new_items.push(item);
                }
                ast::ItemKind::Const(c) => {
                    if let Some(v) = &mut c.value {
                        self.expand_expr(v, depth);
                    }
                    new_items.push(item);
                }
                ast::ItemKind::Static(s) => {
                    if let Some(v) = &mut s.value {
                        self.expand_expr(v, depth);
                    }
                    new_items.push(item);
                }
                ast::ItemKind::Mod(m) => {
                    if let Some(content) = &mut m.content {
                        self.expand_items(&mut content.items, depth);
                    }
                    new_items.push(item);
                }
                _ => {
                    new_items.push(item);
                }
            }
        }
        *items = new_items;
    }

    fn expand_block(&mut self, block: &mut ast::Block, depth: usize) {
        if depth >= MAX_EXPANSION_DEPTH {
            return;
        }
        let mut new_stmts = Vec::with_capacity(block.stmts.len());
        for mut stmt in block.stmts.drain(..) {
            match &mut stmt.kind {
                ast::StmtKind::Local(local) => {
                    if let Some(init) = &mut local.init {
                        self.expand_expr(&mut init.expr, depth);
                        if let Some(div) = &mut init.diverge {
                            self.expand_expr(div, depth);
                        }
                    }
                    new_stmts.push(stmt);
                }
                ast::StmtKind::Macro {
                    path,
                    tokens,
                    is_semi,
                } => {
                    self.expand_ast_token_trees(tokens, depth + 1);
                    if path.is_simple() {
                        if let Some(id) = path.last_ident() {
                            if self.macros.contains_key(id.as_str()) {
                                let mut flat = Vec::new();
                                ast_trees_to_tokens(tokens, &mut flat);
                                if let Some(expanded) = self.try_expand_tokens(id.as_str(), &flat) {
                                    let mut expr_toks = expanded.clone();
                                    expr_toks.push(Token {
                                        kind: TokenKind::Eof,
                                        span: stmt.span,
                                    });
                                    let mut ep = Parser::new(self.source, expr_toks);
                                    if let Ok(mut parsed_expr) = ep.parse_single_expr_eof() {
                                        self.expand_expr(&mut parsed_expr, depth + 1);
                                        stmt.kind = if *is_semi {
                                            ast::StmtKind::Semi(Box::new(parsed_expr))
                                        } else {
                                            ast::StmtKind::Expr(Box::new(parsed_expr))
                                        };
                                        new_stmts.push(stmt);
                                        continue;
                                    }
                                    let mut stmt_toks = expanded;
                                    stmt_toks.push(Token {
                                        kind: TokenKind::Eof,
                                        span: stmt.span,
                                    });
                                    let mut sp = Parser::new(self.source, stmt_toks);
                                    if let Ok(parsed_stmts) = sp.parse_stmts_until_eof() {
                                        let mut tmp_block =
                                            ast::Block::new(parsed_stmts, stmt.span);
                                        self.expand_block(&mut tmp_block, depth + 1);
                                        new_stmts.extend(tmp_block.stmts);
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    new_stmts.push(stmt);
                }
                ast::StmtKind::Expr(e) | ast::StmtKind::Semi(e) => {
                    let mut expanded_expr_opt = None;
                    let mut expanded_stmts_opt = None;
                    if let ast::ExprKind::Macro { path, tokens, .. } = &e.kind {
                        if path.is_simple() {
                            if let Some(id) = path.last_ident() {
                                if self.macros.contains_key(id.as_str()) {
                                    let mut flat = Vec::new();
                                    ast_trees_to_tokens(tokens, &mut flat);
                                    let pre = self.expand_token_stream(&flat, depth + 1);
                                    if let Some(expanded) =
                                        self.try_expand_tokens(id.as_str(), &pre)
                                    {
                                        let mut expr_toks = expanded.clone();
                                        expr_toks.push(Token {
                                            kind: TokenKind::Eof,
                                            span: e.span,
                                        });
                                        let mut ep = Parser::new(self.source, expr_toks);
                                        if let Ok(mut parsed_expr) = ep.parse_single_expr_eof() {
                                            self.expand_expr(&mut parsed_expr, depth + 1);
                                            expanded_expr_opt = Some(parsed_expr);
                                        } else {
                                            let mut stmt_toks = expanded;
                                            stmt_toks.push(Token {
                                                kind: TokenKind::Eof,
                                                span: e.span,
                                            });
                                            let mut sp = Parser::new(self.source, stmt_toks);
                                            if let Ok(parsed_stmts) = sp.parse_stmts_until_eof() {
                                                let mut tmp_block =
                                                    ast::Block::new(parsed_stmts, stmt.span);
                                                self.expand_block(&mut tmp_block, depth + 1);
                                                expanded_stmts_opt = Some(tmp_block.stmts);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(parsed_expr) = expanded_expr_opt {
                        **e = parsed_expr;
                        new_stmts.push(stmt);
                        continue;
                    }
                    if let Some(stmts) = expanded_stmts_opt {
                        new_stmts.extend(stmts);
                        continue;
                    }
                    self.expand_expr(e, depth);
                    new_stmts.push(stmt);
                }
                ast::StmtKind::Item(it) => {
                    let mut one = vec![(**it).clone()];
                    self.expand_items(&mut one, depth);
                    for sub_it in one {
                        new_stmts.push(ast::Stmt::new(
                            ast::StmtKind::Item(Box::new(sub_it)),
                            stmt.span,
                        ));
                    }
                }
                ast::StmtKind::Empty => {
                    new_stmts.push(stmt);
                }
            }
        }
        block.stmts = new_stmts;
    }

    fn expand_expr(&mut self, expr: &mut ast::Expr, depth: usize) {
        if depth >= MAX_EXPANSION_DEPTH {
            return;
        }
        match &mut expr.kind {
            ast::ExprKind::Macro { path, tokens, .. } => {
                // First expand any user macro invocations inside the macro's
                // argument token trees (e.g. `println!("{}", sq!(3))`).
                self.expand_ast_token_trees(tokens, depth + 1);

                // Then if this macro itself is a user-defined `macro_rules!`,
                // expand and parse it as an expression.
                if path.is_simple() {
                    if let Some(id) = path.last_ident() {
                        if self.macros.contains_key(id.as_str()) {
                            let mut flat = Vec::new();
                            ast_trees_to_tokens(tokens, &mut flat);
                            if let Some(mut expanded) = self.try_expand_tokens(id.as_str(), &flat) {
                                expanded.push(Token {
                                    kind: TokenKind::Eof,
                                    span: expr.span,
                                });
                                let mut sub_parser = Parser::new(self.source, expanded);
                                if let Ok(mut parsed) = sub_parser.parse_single_expr_eof() {
                                    self.expand_expr(&mut parsed, depth + 1);
                                    *expr = parsed;
                                }
                            }
                        }
                    }
                }
            }
            ast::ExprKind::Binary { left, right, .. } => {
                self.expand_expr(left, depth);
                self.expand_expr(right, depth);
            }
            ast::ExprKind::Unary { expr: inner, .. }
            | ast::ExprKind::Paren(inner)
            | ast::ExprKind::Try(inner)
            | ast::ExprKind::Await(inner)
            | ast::ExprKind::Deref(inner)
            | ast::ExprKind::Ref { expr: inner, .. }
            | ast::ExprKind::Cast { expr: inner, .. }
            | ast::ExprKind::TypeAscription { expr: inner, .. }
            | ast::ExprKind::Field { expr: inner, .. }
            | ast::ExprKind::TupleField { expr: inner, .. } => {
                self.expand_expr(inner, depth);
            }
            ast::ExprKind::Assign { target, value, .. } => {
                self.expand_expr(target, depth);
                self.expand_expr(value, depth);
            }
            ast::ExprKind::Call { func, args } => {
                self.expand_expr(func, depth);
                for a in args {
                    self.expand_expr(a, depth);
                }
            }
            ast::ExprKind::MethodCall { receiver, args, .. } => {
                self.expand_expr(receiver, depth);
                for a in args {
                    self.expand_expr(a, depth);
                }
            }
            ast::ExprKind::Index { expr: arr, index } => {
                self.expand_expr(arr, depth);
                self.expand_expr(index, depth);
            }
            ast::ExprKind::Tuple(elems) | ast::ExprKind::Array(elems) => {
                for el in elems {
                    self.expand_expr(el, depth);
                }
            }
            ast::ExprKind::ArrayRepeat { element, count } => {
                self.expand_expr(element, depth);
                self.expand_expr(count, depth);
            }
            ast::ExprKind::Struct { fields, rest, .. } => {
                for f in fields {
                    if let Some(v) = &mut f.value {
                        self.expand_expr(v, depth);
                    }
                }
                if let Some(r) = rest {
                    self.expand_expr(r, depth);
                }
            }
            ast::ExprKind::Block(b)
            | ast::ExprKind::Unsafe(b)
            | ast::ExprKind::Async { body: b, .. }
            | ast::ExprKind::Loop { body: b, .. } => {
                self.expand_block(b, depth);
            }
            ast::ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expand_expr(condition, depth);
                self.expand_block(then_branch, depth);
                if let Some(el) = else_branch {
                    self.expand_expr(el, depth);
                }
            }
            ast::ExprKind::IfLet {
                expr: scrut,
                then_branch,
                else_branch,
                ..
            } => {
                self.expand_expr(scrut, depth);
                self.expand_block(then_branch, depth);
                if let Some(el) = else_branch {
                    self.expand_expr(el, depth);
                }
            }
            ast::ExprKind::While {
                condition, body, ..
            } => {
                self.expand_expr(condition, depth);
                self.expand_block(body, depth);
            }
            ast::ExprKind::WhileLet {
                expr: scrut, body, ..
            } => {
                self.expand_expr(scrut, depth);
                self.expand_block(body, depth);
            }
            ast::ExprKind::For { iter, body, .. } => {
                self.expand_expr(iter, depth);
                self.expand_block(body, depth);
            }
            ast::ExprKind::Match { scrutinee, arms } => {
                self.expand_expr(scrutinee, depth);
                for arm in arms {
                    if let Some(g) = &mut arm.guard {
                        self.expand_expr(g, depth);
                    }
                    self.expand_expr(&mut arm.body, depth);
                }
            }
            ast::ExprKind::Closure { body, .. } => {
                self.expand_expr(body, depth);
            }
            ast::ExprKind::Return(opt) | ast::ExprKind::Break { value: opt, .. } => {
                if let Some(v) = opt {
                    self.expand_expr(v, depth);
                }
            }
            ast::ExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.expand_expr(s, depth);
                }
                if let Some(e) = end {
                    self.expand_expr(e, depth);
                }
            }
            ast::ExprKind::Handle { body, handlers, .. } => {
                self.expand_block(body, depth);
                for h in handlers {
                    self.expand_expr(&mut h.body, depth);
                }
            }
            ast::ExprKind::Resume(opt) => {
                if let Some(v) = opt {
                    self.expand_expr(v, depth);
                }
            }
            ast::ExprKind::Perform { args, .. } => {
                for a in args {
                    self.expand_expr(a, depth);
                }
            }
            _ => {}
        }
    }
}
