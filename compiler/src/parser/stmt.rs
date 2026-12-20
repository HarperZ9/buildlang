// ===============================================================================
// BUILDLANG PARSER - STATEMENT PARSING
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! Statement and block parsing.
//!
//! This module handles parsing of statements, blocks, and local bindings.

use super::{ParseError, ParseErrorKind, ParseResult, Parser};
use crate::ast::*;
use crate::lexer::{Delimiter, Keyword, TokenKind};

impl<'a> Parser<'a> {
    /// Parse a block: `{ statements... }`
    pub fn parse_block(&mut self) -> ParseResult<Block> {
        let start = self.expect(&TokenKind::OpenDelim(Delimiter::Brace))?.span;
        let pushed_colon_scope = !self.colon_fn_scopes.is_empty();
        if pushed_colon_scope {
            self.colon_fn_scopes.push(std::collections::HashSet::new());
        }

        let mut stmts = Vec::new();

        while !self.check(&TokenKind::CloseDelim(Delimiter::Brace)) && !self.is_eof() {
            match self.parse_stmt() {
                Ok(stmt) => stmts.push(stmt),
                Err(e) => {
                    self.errors.push(e);
                    self.recover_to_stmt();
                }
            }
        }

        if pushed_colon_scope {
            self.colon_fn_scopes.pop();
        }
        let end = self.expect(&TokenKind::CloseDelim(Delimiter::Brace))?.span;
        let span = start.merge(&end);

        Ok(Block {
            stmts,
            span,
            id: NodeId::DUMMY,
        })
    }

    /// Parse a statement.
    pub fn parse_stmt(&mut self) -> ParseResult<Stmt> {
        let attrs = self.parse_outer_attrs()?;
        let start = self.current_span();

        // Check for item statements
        if self.is_item_start() {
            let item = self.parse_item()?;
            let span = item.span;
            return Ok(Stmt::new(StmtKind::Item(Box::new(item)), span));
        }

        match self.current_kind().clone() {
            // =================================================================
            // LET STATEMENT
            // =================================================================
            TokenKind::Keyword(Keyword::Let) => self.parse_let_stmt(attrs),

            // =================================================================
            // SEMICOLON (empty statement)
            // =================================================================
            TokenKind::Semi => {
                self.advance();
                Ok(Stmt::new(StmtKind::Empty, start))
            }

            // =================================================================
            // SHORT MUTABLE LOCAL BINDING: `x := expr`
            // =================================================================
            TokenKind::Ident | TokenKind::RawIdent
                if matches!(self.peek().kind, TokenKind::Colon)
                    && matches!(self.peek_n(2).kind, TokenKind::Eq)
                    && self.peek().span.end == self.peek_n(2).span.start =>
            {
                self.parse_walrus_stmt(attrs)
            }

            // =================================================================
            // COLON-FUNCTION GO-STYLE ZEROED ARRAY LOCAL: `[257]table`
            // =================================================================
            TokenKind::OpenDelim(Delimiter::Bracket)
                if !self.colon_fn_scopes.is_empty()
                    && matches!(
                        self.peek().kind,
                        TokenKind::Literal {
                            kind: crate::lexer::LiteralKind::Int { .. },
                            ..
                        }
                    )
                    && matches!(
                        self.peek_n(2).kind,
                        TokenKind::CloseDelim(Delimiter::Bracket)
                    )
                    && matches!(self.peek_n(3).kind, TokenKind::Ident | TokenKind::RawIdent) =>
            {
                self.parse_colon_prefix_array_stmt(attrs)
            }

            // =================================================================
            // COLON-FUNCTION FIRST-ASSIGNMENT BINDING: `x = expr`
            // =================================================================
            TokenKind::Ident | TokenKind::RawIdent
                if !self.colon_fn_scopes.is_empty()
                    && matches!(self.peek().kind, TokenKind::Eq)
                    && !self.is_colon_local_declared(
                        self.token_text(self.current_span())
                            .trim_start_matches("r#"),
                    ) =>
            {
                self.parse_colon_first_assign_stmt(attrs)
            }

            // =================================================================
            // EXPRESSION STATEMENT
            // =================================================================
            _ => self.parse_expr_stmt(attrs),
        }
    }

    pub(super) fn parse_walrus_stmt(&mut self, attrs: Vec<Attribute>) -> ParseResult<Stmt> {
        let start = self.current_span();
        let ident = self.expect_ident()?;
        self.expect(&TokenKind::Colon)?;
        self.expect(&TokenKind::Eq)?;
        let value = self.parse_expr()?;
        let end_span = if self.eat(&TokenKind::Semi) {
            self.tokens[self.pos - 1].span
        } else {
            value.span
        };
        let span = start.merge(&end_span);
        let i64_ty = || {
            Type::new(
                TypeKind::Path(Path::from_ident(Ident::new("i64", span))),
                span,
            )
        };
        let ty = match &value.kind {
            ExprKind::ArrayRepeat { element, count } => {
                if matches!(
                    &element.kind,
                    ExprKind::Literal(Literal::Int { suffix: None, .. })
                ) {
                    Some(Box::new(Type::new(
                        TypeKind::Array {
                            elem: Box::new(i64_ty()),
                            len: count.clone(),
                        },
                        span,
                    )))
                } else {
                    None
                }
            }
            _ if Self::walrus_defaults_to_i64(&value) => Some(Box::new(i64_ty())),
            _ => None,
        };
        let pattern = Pattern::new(
            PatternKind::Ident {
                mutability: Mutability::Mutable,
                name: ident,
                subpattern: None,
            },
            start,
        );
        if !self.colon_fn_scopes.is_empty() {
            if let PatternKind::Ident { ref name, .. } = pattern.kind {
                self.declare_colon_local(name.name.as_ref());
            }
        }
        let local = Local {
            attrs,
            pattern,
            ty,
            init: Some(LocalInit {
                expr: Box::new(value),
                diverge: None,
            }),
            span,
            id: NodeId::DUMMY,
        };
        Ok(Stmt::new(StmtKind::Local(Box::new(local)), span))
    }

    pub(super) fn parse_colon_prefix_array_stmt(
        &mut self,
        attrs: Vec<Attribute>,
    ) -> ParseResult<Stmt> {
        let start = self.current_span();
        self.expect(&TokenKind::OpenDelim(Delimiter::Bracket))?;
        let count = self.parse_expr()?;
        self.expect(&TokenKind::CloseDelim(Delimiter::Bracket))?;
        let ident = self.expect_ident()?;
        let end_span = if self.eat(&TokenKind::Semi) {
            self.tokens[self.pos - 1].span
        } else {
            ident.span
        };
        let span = start.merge(&end_span);
        self.declare_colon_local(ident.name.as_ref());
        let i64_ty = Type::new(
            TypeKind::Path(Path::from_ident(Ident::new("i64", span))),
            span,
        );
        let arr_ty = Type::new(
            TypeKind::Array {
                elem: Box::new(i64_ty),
                len: Box::new(count.clone()),
            },
            span,
        );
        let zero_elem = Expr::new(
            ExprKind::Literal(Literal::Int {
                value: 0,
                suffix: None,
                base: crate::lexer::IntBase::Decimal,
            }),
            start,
        );
        let init_val = Expr::new(
            ExprKind::ArrayRepeat {
                element: Box::new(zero_elem),
                count: Box::new(count),
            },
            span,
        );
        let ident_span = ident.span;
        let pattern = Pattern::new(
            PatternKind::Ident {
                mutability: Mutability::Mutable,
                name: ident,
                subpattern: None,
            },
            ident_span,
        );
        let local = Local {
            attrs,
            pattern,
            ty: Some(Box::new(arr_ty)),
            init: Some(LocalInit {
                expr: Box::new(init_val),
                diverge: None,
            }),
            span,
            id: NodeId::DUMMY,
        };
        Ok(Stmt::new(StmtKind::Local(Box::new(local)), span))
    }

    pub(super) fn parse_colon_first_assign_stmt(
        &mut self,
        attrs: Vec<Attribute>,
    ) -> ParseResult<Stmt> {
        let start = self.current_span();
        let ident = self.expect_ident()?;
        self.expect(&TokenKind::Eq)?;
        let value = self.parse_expr()?;
        let end_span = if self.eat(&TokenKind::Semi) {
            self.tokens[self.pos - 1].span
        } else {
            value.span
        };
        let span = start.merge(&end_span);
        self.declare_colon_local(ident.name.as_ref());
        let i64_ty = || {
            Type::new(
                TypeKind::Path(Path::from_ident(Ident::new("i64", span))),
                span,
            )
        };
        let ty = match &value.kind {
            ExprKind::ArrayRepeat { element, count } => {
                if matches!(
                    &element.kind,
                    ExprKind::Literal(Literal::Int { suffix: None, .. })
                ) {
                    Some(Box::new(Type::new(
                        TypeKind::Array {
                            elem: Box::new(i64_ty()),
                            len: count.clone(),
                        },
                        span,
                    )))
                } else {
                    None
                }
            }
            _ if Self::walrus_defaults_to_i64(&value) => Some(Box::new(i64_ty())),
            _ => None,
        };
        let pattern = Pattern::new(
            PatternKind::Ident {
                mutability: Mutability::Mutable,
                name: ident,
                subpattern: None,
            },
            start,
        );
        let local = Local {
            attrs,
            pattern,
            ty,
            init: Some(LocalInit {
                expr: Box::new(value),
                diverge: None,
            }),
            span,
            id: NodeId::DUMMY,
        };
        Ok(Stmt::new(StmtKind::Local(Box::new(local)), span))
    }

    fn walrus_defaults_to_i64(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Literal(Literal::Int { suffix: None, .. }) => true,
            ExprKind::Unary {
                op: UnaryOp::Neg | UnaryOp::BitNot,
                expr: inner,
            } => Self::walrus_defaults_to_i64(inner),
            ExprKind::Binary { op, left, right } => {
                matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Rem
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                        | BinOp::Shl
                        | BinOp::Shr
                ) && (Self::walrus_defaults_to_i64(left) || Self::walrus_defaults_to_i64(right))
            }
            ExprKind::Paren(inner) => Self::walrus_defaults_to_i64(inner),
            ExprKind::MethodCall { method, .. } => method.name.as_ref() == "parse_int",
            _ => false,
        }
    }

    pub(super) fn parse_inline_control_stmt(&mut self) -> ParseResult<Block> {
        if self.check(&TokenKind::OpenDelim(Delimiter::Brace)) {
            return self.parse_block();
        }
        let pushed_colon_scope = !self.colon_fn_scopes.is_empty();
        if pushed_colon_scope {
            self.colon_fn_scopes.push(std::collections::HashSet::new());
        }
        let stmt_res = self.parse_stmt();
        if pushed_colon_scope {
            self.colon_fn_scopes.pop();
        }
        let stmt = stmt_res?;
        let span = stmt.span;
        let stmt = match stmt.kind {
            StmtKind::Expr(e) if !self.expr_is_complete(&e) => Stmt::new(StmtKind::Semi(e), span),
            other => Stmt::new(other, span),
        };
        Ok(Block {
            stmts: vec![stmt],
            span,
            id: NodeId::DUMMY,
        })
    }

    /// Parse a let statement: `let pattern: type = expr;`
    fn parse_let_stmt(&mut self, attrs: Vec<Attribute>) -> ParseResult<Stmt> {
        let start = self.expect_keyword(Keyword::Let)?;

        let pattern = self.parse_pattern()?;

        let ty = if self.eat(&TokenKind::Colon) {
            Some(Box::new(self.parse_type()?))
        } else {
            None
        };

        let init = if self.eat(&TokenKind::Eq) {
            let value = self.parse_expr()?;

            // Check for else branch (let-else)
            let diverge = if self.eat_keyword(Keyword::Else) {
                let block = self.parse_block()?;
                let block_span = block.span;
                let expr = Expr {
                    kind: ExprKind::Block(Box::new(block)),
                    span: block_span,
                    id: NodeId::DUMMY,
                    attrs: Vec::new(),
                };
                Some(Box::new(expr))
            } else {
                None
            };

            Some(LocalInit {
                expr: Box::new(value),
                diverge,
            })
        } else {
            None
        };

        let end = self.expect(&TokenKind::Semi)?.span;
        let span = start.merge(&end);

        let local = Local {
            attrs,
            pattern,
            ty,
            init,
            span,
            id: NodeId::DUMMY,
        };

        Ok(Stmt::new(StmtKind::Local(Box::new(local)), span))
    }

    /// Parse an expression statement.
    fn parse_expr_stmt(&mut self, _attrs: Vec<Attribute>) -> ParseResult<Stmt> {
        // Statement position: a block-like leading expression (`if`, `match`,
        // `{...}`, a loop, `unsafe`/`async`/`handle`) terminates at its closing
        // brace and does not bind a trailing operator, so `if c { .. }` on one
        // line and `*ptr = v;` on the next parse as two statements.
        let expr = self.parse_stmt_expr()?;
        let start = expr.span;

        let self_delimited_stmt = matches!(
            expr.kind,
            ExprKind::Assign { .. }
                | ExprKind::Return(_)
                | ExprKind::Break { .. }
                | ExprKind::Continue { .. }
        );
        let needs_semi = !self.expr_is_complete(&expr) && !self_delimited_stmt;

        if self.eat(&TokenKind::Semi) {
            // Expression with semicolon - value is discarded
            let span = start.merge(&self.tokens[self.pos - 1].span);
            Ok(Stmt::new(StmtKind::Semi(Box::new(expr)), span))
        } else if needs_semi {
            // Check if we're at the end of a block or end of a top-level colon function
            if self.check(&TokenKind::CloseDelim(Delimiter::Brace))
                || (self.colon_fn_scopes.len() == 1 && self.at_colon_fn_end(expr.span.end))
            {
                // Expression is the final expression of the block
                Ok(Stmt::new(StmtKind::Expr(Box::new(expr)), start))
            } else {
                // Missing semicolon: the exact fix inserts it right after
                // the expression, not at the next token.
                let after =
                    crate::lexer::Span::new(expr.span.end, expr.span.end, expr.span.source_id);
                Err(
                    ParseError::new(ParseErrorKind::ExpectedSemicolon, self.current_span())
                        .with_fix(crate::diagnostics::Fix::insert(
                            "add a `;` at the end of the statement",
                            after,
                            ";",
                            true,
                        )),
                )
            }
        } else if self_delimited_stmt {
            Ok(Stmt::new(StmtKind::Semi(Box::new(expr)), start))
        } else {
            // Block expression, no semicolon needed
            Ok(Stmt::new(StmtKind::Expr(Box::new(expr)), start))
        }
    }

    /// Check if an expression is "complete" (doesn't require a semicolon).
    fn expr_is_complete(&self, expr: &Expr) -> bool {
        matches!(
            expr.kind,
            ExprKind::If { .. }
                | ExprKind::IfLet { .. }
                | ExprKind::Match { .. }
                | ExprKind::Loop { .. }
                | ExprKind::While { .. }
                | ExprKind::WhileLet { .. }
                | ExprKind::For { .. }
                | ExprKind::Block(_)
                | ExprKind::Unsafe(_)
                | ExprKind::Async { .. }
        )
    }

    /// Check if the current token starts an item.
    fn is_item_start(&self) -> bool {
        // Check for visibility first
        if self.check_keyword(Keyword::Pub) {
            return true;
        }

        if self.check(&TokenKind::Pound)
            && matches!(self.peek().kind, TokenKind::OpenDelim(Delimiter::Bracket))
        {
            return true;
        }

        match self.current_kind() {
            TokenKind::Keyword(kw) => match kw {
                // unsafe/async are only item starts when followed by fn/impl/trait/mod
                // (e.g., `unsafe fn`, `unsafe impl`). Standalone `unsafe { ... }` blocks
                // are expressions, not items.
                Keyword::Unsafe | Keyword::Async => {
                    matches!(
                        self.peek().kind,
                        TokenKind::Keyword(Keyword::Fn)
                            | TokenKind::Keyword(Keyword::Impl)
                            | TokenKind::Keyword(Keyword::Trait)
                            | TokenKind::Keyword(Keyword::Mod)
                            | TokenKind::Keyword(Keyword::Extern)
                    )
                }
                // `effect` starts an item only when followed by the effect
                // name (`effect Foo { .. }`). Used as a value (`effect.run()`,
                // or a local named `effect`), it is an expression handled by
                // the value-context-keyword path, not an item declaration.
                Keyword::Effect => {
                    matches!(self.peek().kind, TokenKind::Ident | TokenKind::RawIdent)
                }
                _ => matches!(
                    kw,
                    Keyword::Fn
                        | Keyword::Struct
                        | Keyword::Enum
                        | Keyword::Trait
                        | Keyword::Impl
                        | Keyword::Type
                        | Keyword::Const
                        | Keyword::Static
                        | Keyword::Mod
                        | Keyword::Use
                        | Keyword::Extern
                        | Keyword::Macro
                ),
            },
            _ => false,
        }
    }

    /// Parse multiple statements until end of block.
    pub fn parse_stmts(&mut self) -> ParseResult<Vec<Stmt>> {
        let mut stmts = Vec::new();

        while !self.check(&TokenKind::CloseDelim(Delimiter::Brace)) && !self.is_eof() {
            match self.parse_stmt() {
                Ok(stmt) => stmts.push(stmt),
                Err(e) => {
                    self.errors.push(e);
                    self.recover_to_stmt();
                }
            }
        }

        Ok(stmts)
    }

    /// Parse an optional block or expression.
    pub fn parse_block_or_expr(&mut self) -> ParseResult<Expr> {
        if self.check(&TokenKind::OpenDelim(Delimiter::Brace)) {
            let block = self.parse_block()?;
            let span = block.span;
            Ok(Expr::new(ExprKind::Block(Box::new(block)), span))
        } else {
            self.parse_expr()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::{Lexer, SourceFile as LexerSourceFile};

    fn parse_stmt_from_str(s: &str) -> ParseResult<Stmt> {
        let source = LexerSourceFile::new("test.bld", format!("fn test() {{ {} }}", s));
        let mut lexer = Lexer::new(&source);
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(&source, tokens);
        // Skip fn test() {
        parser.advance(); // fn
        parser.advance(); // test
        parser.advance(); // (
        parser.advance(); // )
        parser.advance(); // {
        parser.parse_stmt()
    }

    #[test]
    fn test_let_stmt() {
        // Basic let
        let result = parse_stmt_from_str("let x = 42;");
        assert!(result.is_ok());

        // Let with type
        let result = parse_stmt_from_str("let x: i32 = 42;");
        assert!(result.is_ok());

        // Let without initializer
        let result = parse_stmt_from_str("let x: i32;");
        assert!(result.is_ok());
    }

    #[test]
    fn test_expr_stmt() {
        let result = parse_stmt_from_str("x + 1;");
        assert!(result.is_ok());
    }

    /// Parse a whole function body and return the parser's collected errors.
    fn parse_fn_body_errors(body: &str) -> Vec<String> {
        let source = LexerSourceFile::new("test.bld", format!("fn test() {{ {} }}", body));
        let mut lexer = Lexer::new(&source);
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(&source, tokens);
        let _ = parser.parse();
        parser.errors().iter().map(|e| e.message()).collect()
    }

    #[test]
    fn block_like_statement_does_not_swallow_next_deref_assignment() {
        // A block-like statement (`if`, `match`, bare block, loop, `unsafe`)
        // is complete at its closing brace: a following line that begins with
        // a prefix operator (`*ptr = v`, `*acc += n`, `-x`) is a SEPARATE
        // statement, not a trailing operand of the block. Before the
        // ExprWithBlock fix the `*` bound as multiplication continuing the
        // block, and the later `=`/`+=` made the block the invalid left side
        // of an assignment ("invalid left-hand side of assignment"). Each case
        // is the shape found in the corpus (oracle/lib, nexus/diagnostics).
        let bodies = [
            "if sum > 0.0 { normalize(); }\n*run_length_probs = new_probs;",
            "if a > b { record(); }\n*self.usage.entry(k).or_insert(0) += size;",
            "match tag { A => one(), B => two() }\n*out = done;",
            "unsafe { touch(); }\n*p = q;",
            "{ let t = 1; use_it(t); }\n*p = q;",
        ];
        for body in bodies {
            let errors = parse_fn_body_errors(body);
            assert!(
                errors.is_empty(),
                "block-like statement followed by a deref-assignment should parse \
                 as two statements, got errors for {body:?}: {errors:?}"
            );
        }
    }

    #[test]
    fn assignment_with_block_like_right_side_still_binds() {
        // The fix is scoped to statement position: a block-like expression on
        // the RIGHT of `=` (value position) is unaffected and still parses as
        // the assignment's value. This guards against a fix that stopped
        // operator binding everywhere.
        let errors = parse_fn_body_errors("let x = if c { 1 } else { 2 };\nuse_it(x);");
        assert!(
            errors.is_empty(),
            "a block-like expression in value position must still parse, got: {errors:?}"
        );
    }

    #[test]
    fn effect_as_value_is_not_an_item_start() {
        // `effect` is a value-context keyword. When it names a value -- a local
        // called `effect`, a method call on one -- a statement that starts with
        // it must parse as an expression, not an effect declaration. These are
        // the corpus forms (photon/post_processing, refract/system, refract/lib,
        // wavelength/video) that reported `expected identifier, found `.`` when
        // `effect` was treated as an unconditional item start.
        let bodies = [
            "effect.execute(ctx, cmd, input, out);",
            "effect.apply(ctx);",
            "effect.process(&mut frame);",
            "let e = effect;",
        ];
        for body in bodies {
            let errors = parse_fn_body_errors(body);
            assert!(
                errors.is_empty(),
                "`effect` as a value should parse as an expression, got errors for {body:?}: {errors:?}"
            );
        }
    }

    #[test]
    fn effect_declaration_is_still_an_item_start() {
        // The value-context change above must not stop `effect <Name> { .. }`
        // from parsing as an effect declaration: `effect` followed by an
        // identifier is still an item start.
        let errors = parse_fn_body_errors("effect Logger {}");
        assert!(
            errors.is_empty(),
            "`effect Name {{}}` should still parse as an effect declaration, got: {errors:?}"
        );
    }

    #[test]
    fn if_let_block_statement_needs_no_semicolon() {
        // A non-tail `if let { ... }` is a block-expression statement, so no
        // trailing `;` is required -- the same as a plain `if { ... }`. A second
        // statement follows the first, so the first is not in tail position.
        let errors = parse_fn_body_errors(
            "if let Some(x) = opt { use_it(x); }\n\
             if let Some(y) = other { use_it(y); }\n\
             done();",
        );
        assert!(
            errors.is_empty(),
            "consecutive `if let` statements should parse without a semicolon, got: {errors:?}"
        );
    }

    #[test]
    fn plain_if_block_statement_needs_no_semicolon() {
        // Control: the plain `if` case that already worked, guarding the shared
        // `expr_is_complete` path against regression.
        let errors = parse_fn_body_errors(
            "if a { one(); }\n\
             if b { two(); }\n\
             done();",
        );
        assert!(
            errors.is_empty(),
            "consecutive `if` statements should parse, got: {errors:?}"
        );
    }

    #[test]
    fn turbofish_on_path_call_parses() {
        // `path::seg::<T>()` turbofish on a plain `::`-path (not a `.method`
        // call and not `Self::`) was rejected with `expected identifier, found
        // `<``, because the path loop ate the `::` and then demanded an ident.
        let errors = parse_fn_body_errors(
            "let n = std::mem::size_of::<i32>();\n\
             let r = rand::random::<f32>();\n\
             let v = Vec::<u8>::new();",
        );
        assert!(
            errors.is_empty(),
            "turbofish path calls should parse, got: {errors:?}"
        );
    }
}
