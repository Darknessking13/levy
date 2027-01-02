//! Hand-written recursive-descent + Pratt parser for the complete Levy
//! grammar (spec §2, grammar.ebnf). Produces an index-based AST; unsupported
//! later-stage constructs still parse and are rejected downstream with
//! "not yet implemented" diagnostics.

use levy_ast::*;
use levy_diag::{Diagnostic, SourceId, Span};
use levy_lexer::{
    decode_char_literal, decode_token_literal, parse_float_literal, parse_int_literal, Token,
    TokenKind,
};

pub struct ParseResult {
    pub ast: Ast,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse(source: SourceId, src: &str, tokens: &[Token]) -> ParseResult {
    let mut p = Parser {
        source,
        src,
        tokens,
        pos: 0,
        depth: 0,
        ast: Ast::new(),
        diagnostics: Vec::new(),
    };
    p.parse_program();
    ParseResult { ast: p.ast, diagnostics: p.diagnostics }
}

struct Parser<'a> {
    source: SourceId,
    src: &'a str,
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
    ast: Ast,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Parser<'a> {
    // Stop at EOF on a resource error so unwinding productions cannot retry
    // the same token indefinitely. Ordinary syntax errors still synchronize.
    fn nested(&mut self, parse: impl FnOnce(&mut Self) -> NodeId) -> NodeId {
        if self.depth >= 64 {
            let span = self.span_here();
            self.error(span, "syntax nesting limit exceeded");
            self.pos = self.tokens.len();
            return self.ast.add(NodeKind::ErrorExpr, span);
        }
        self.depth += 1;
        let id = parse(self);
        self.depth -= 1;
        id
    }
    // ------------------------------------------------------------------
    // Token helpers
    // ------------------------------------------------------------------

    fn peek(&self) -> Token {
        self.tokens
            .get(self.pos)
            .copied()
            .unwrap_or_else(|| Token {
                kind: TokenKind::Eof,
                span: Span::new(self.source, self.src.len() as u32, self.src.len() as u32),
            })
    }

    fn peek_kind(&self) -> TokenKind {
        self.peek().kind
    }

    fn peek_at(&self, off: usize) -> TokenKind {
        self.tokens
            .get(self.pos + off)
            .map(|t| t.kind)
            .unwrap_or(TokenKind::Eof)
    }

    fn check(&self, kind: TokenKind) -> bool {
        self.peek_kind() == kind
    }

    fn eat(&mut self, kind: TokenKind) -> Option<Token> {
        if self.check(kind) {
            let t = self.peek();
            self.pos += 1;
            Some(t)
        } else {
            None
        }
    }

    fn advance(&mut self) -> Token {
        let t = self.peek();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    fn span_here(&self) -> Span {
        self.peek().span
    }

    fn prev_span(&self) -> Span {
        if self.pos > 0 {
            self.tokens[self.pos - 1].span
        } else {
            self.span_here()
        }
    }

    fn text(&self, span: Span) -> &'a str {
        let s = span.start as usize;
        let e = (span.end as usize).min(self.src.len());
        if s <= e && e <= self.src.len() && self.src.is_char_boundary(s) && self.src.is_char_boundary(e)
        {
            &self.src[s..e]
        } else {
            ""
        }
    }

    fn found_text(&self) -> String {
        let t = self.peek();
        match t.kind {
            TokenKind::Eof => "end of file".to_string(),
            TokenKind::Ident => format!("`{}`", self.text(t.span)),
            _ => {
                let text = self.text(t.span);
                if text.is_empty() {
                    format!("`{}`", t.kind.describe())
                } else {
                    format!("`{}`", text.escape_default())
                }
            }
        }
    }

    fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.diagnostics.push(Diagnostic::error("E0001", msg, span));
    }

    fn error_here(&mut self, msg: impl Into<String>) {
        let sp = self.span_here();
        self.error(sp, msg);
    }

    fn expect(&mut self, kind: TokenKind) -> Option<Token> {
        if self.check(kind) {
            Some(self.advance())
        } else {
            let found = self.found_text();
            let mut msg = format!("expected `{}`, found {}", kind.describe(), found);
            if kind == TokenKind::Ident {
                msg = format!("expected identifier, found {}", found);
            }
            self.error_here(msg);
            None
        }
    }

    fn expect_ident(&mut self) -> Name {
        if self.check(TokenKind::Ident) {
            let t = self.advance();
            Name::new(self.text(t.span), t.span)
        } else {
            let found = self.found_text();
            let sp = self.span_here();
            self.error(sp, format!("expected identifier, found {}", found));
            Name::new("", sp)
        }
    }

    fn is_ident_text(&self, text: &str) -> bool {
        self.check(TokenKind::Ident) && self.text(self.peek().span) == text
    }

    fn synchronize_item(&mut self) {
        let mut depth = 0i32;
        loop {
            let kind = self.peek_kind();
            if kind == TokenKind::Eof {
                return;
            }
            if depth == 0 {
                match kind {
                    TokenKind::KwPub
                    | TokenKind::KwStruct
                    | TokenKind::KwEnum
                    | TokenKind::KwImpl
                    | TokenKind::KwType
                    | TokenKind::KwFn
                    | TokenKind::KwExtern
                    | TokenKind::KwExport
                    | TokenKind::KwThread
                    | TokenKind::KwPure
                    | TokenKind::KwSpec
                    | TokenKind::KwRecursive
                    | TokenKind::KwLet
                    | TokenKind::KwVar
                    | TokenKind::KwConst
                    | TokenKind::KwImport
                        if self.pos > 0 =>
                    {
                        return;
                    }
                    TokenKind::Semi => {
                        self.advance();
                        return;
                    }
                    _ => {}
                }
            }
            match kind {
                TokenKind::LCurly => depth += 1,
                TokenKind::RCurly => {
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            self.advance();
        }
    }

    fn synchronize_stmt(&mut self) {
        loop {
            match self.peek_kind() {
                TokenKind::Eof | TokenKind::RCurly => return,
                TokenKind::Semi => {
                    self.advance();
                    return;
                }
                TokenKind::KwLet
                | TokenKind::KwVar
                | TokenKind::KwConst
                | TokenKind::KwIf
                | TokenKind::KwWhile
                | TokenKind::KwFor
                | TokenKind::KwLoop
                | TokenKind::KwMatch
                | TokenKind::KwReturn
                | TokenKind::KwBreak
                | TokenKind::KwContinue
                | TokenKind::KwDefer
                | TokenKind::KwGuard
                | TokenKind::KwAssert
                | TokenKind::KwBail => return,
                _ => {
                    self.advance();
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Program structure
    // ------------------------------------------------------------------

    fn parse_program(&mut self) {
        while self.check(TokenKind::KwImport)
            || (self.check(TokenKind::KwPub) && self.peek_at(1) == TokenKind::KwImport)
        {
            let before = self.pos;
            if let Some(id) = self.parse_import() {
                self.ast.imports.push(id);
            }
            if self.pos == before {
                self.advance();
            }
        }
        while !self.check(TokenKind::Eof) {
            let before = self.pos;
            if let Some(id) = self.parse_top_decl() {
                self.ast.items.push(id);
            }
            if self.pos == before {
                self.advance();
            }
        }
    }

    /// `thread` is a keyword but also the name of the `std::thread` module
    /// and a valid path segment (`std::thread`, `thread::sleep_ms`). Contextual
    /// identifiers are accepted only where a name/path segment is expected.
    fn expect_contextual_name(&mut self) -> Name {
        if self.check(TokenKind::Ident) || self.check(TokenKind::KwThread) {
            let t = self.advance();
            Name::new(self.text(t.span), t.span)
        } else {
            self.expect_ident()
        }
    }

    fn parse_module_path(&mut self) -> Vec<Name> {
        let mut path = vec![self.expect_contextual_name()];
        while self.check(TokenKind::ColonColon) {
            // Stop before `::{ ... }`.
            if self.peek_at(1) == TokenKind::LCurly {
                break;
            }
            self.advance();
            // A path component after `::` cannot start an assert statement.
            if let Some(token) = self.eat(TokenKind::KwAssert) {
                path.push(Name::new(self.text(token.span), token.span));
            } else {
                path.push(self.expect_contextual_name());
            }
        }
        path
    }

    fn parse_import(&mut self) -> Option<NodeId> {
        let start = self.span_here();
        let is_pub = self.eat(TokenKind::KwPub).is_some();
        self.expect(TokenKind::KwImport)?;
        let path = self.parse_module_path();
        let spec = if self.eat(TokenKind::KwAs).is_some() {
            ImportSpec::Alias(self.expect_ident())
        } else if self.check(TokenKind::ColonColon) && self.peek_at(1) == TokenKind::LCurly {
            self.advance();
            self.advance();
            let mut items = Vec::new();
            while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
                items.push(self.expect_contextual_name());
                if self.eat(TokenKind::Comma).is_none() {
                    break;
                }
            }
            self.expect(TokenKind::RCurly);
            ImportSpec::Items(items)
        } else {
            ImportSpec::None
        };
        self.expect(TokenKind::Semi);
        let end = self.prev_span();
        Some(self.ast.add(
            NodeKind::Import(ImportDecl { is_pub, path, spec, span: start.merge(end) }),
            start.merge(end),
        ))
    }

    fn parse_top_decl(&mut self) -> Option<NodeId> {
        let start_span = self.span_here();
        match self.peek_kind() {
            TokenKind::KwPub => {
                self.advance();
                match self.peek_kind() {
                    TokenKind::KwStruct => self.parse_struct(true, false),
                    TokenKind::KwEnum => self.parse_enum(true),
                    TokenKind::KwImpl => self.parse_impl(),
                    TokenKind::KwType => self.parse_type_alias(true),
                    TokenKind::KwExtern => {
                        if self.peek_at(1) == TokenKind::KwStruct {
                            self.advance();
                            self.parse_struct(true, true)
                        } else if self.peek_at(1) == TokenKind::StrLit
                            && self.peek_at(2) == TokenKind::LCurly
                        {
                            self.error_here("`pub` is not allowed on an `extern` block");
                            self.parse_extern_block()
                        } else {
                            self.parse_fn_decl(true, false)
                        }
                    }
                    TokenKind::KwFn
                    | TokenKind::KwExport
                    | TokenKind::KwThread
                    | TokenKind::KwPure
                    | TokenKind::KwSpec
                    | TokenKind::KwRecursive => self.parse_fn_decl(true, false),
                    TokenKind::KwLet | TokenKind::KwVar | TokenKind::KwConst => {
                        self.parse_global(true)
                    }
                    _ => {
                        self.error_here("expected a declaration after `pub`");
                        self.synchronize_item();
                        None
                    }
                }
            }
            TokenKind::KwStruct => self.parse_struct(false, false),
            TokenKind::KwEnum => self.parse_enum(false),
            TokenKind::KwImpl => self.parse_impl(),
            TokenKind::KwType => self.parse_type_alias(false),
            TokenKind::KwFn
            | TokenKind::KwExport
            | TokenKind::KwThread
            | TokenKind::KwPure
            | TokenKind::KwSpec
            | TokenKind::KwRecursive => self.parse_fn_decl(false, false),
            TokenKind::KwExtern => match self.peek_at(1) {
                TokenKind::KwStruct => {
                    self.advance();
                    self.parse_struct(false, true)
                }
                TokenKind::StrLit if self.peek_at(2) == TokenKind::LCurly => {
                    self.parse_extern_block()
                }
                _ => self.parse_fn_decl(false, false),
            },
            TokenKind::KwLet | TokenKind::KwVar | TokenKind::KwConst => self.parse_global(false),
            _ => {
                let found = self.found_text();
                self.error(start_span, format!("unexpected {} at top level", found));
                self.advance();
                self.synchronize_item();
                None
            }
        }
    }

    fn parse_generic_params(&mut self) -> Vec<NodeId> {
        let mut out = Vec::new();
        if self.eat(TokenKind::LBracket).is_none() {
            return out;
        }
        while !self.check(TokenKind::RBracket) && !self.check(TokenKind::Eof) {
            let start = self.span_here();
            let kind = if self.eat(TokenKind::KwConst).is_some() {
                let name = self.expect_ident();
                self.expect(TokenKind::Colon);
                let ty = self.parse_type();
                GenericParamKind::Const { name, ty }
            } else {
                let name = self.expect_ident();
                let bound = if self.eat(TokenKind::Colon).is_some() {
                    Some(self.parse_fn_type())
                } else {
                    None
                };
                GenericParamKind::Type { name, bound }
            };
            let end = self.prev_span();
            out.push(self.ast.add(
                NodeKind::GenericParam(GenericParam { kind, span: start.merge(end) }),
                start.merge(end),
            ));
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
        }
        self.expect(TokenKind::RBracket);
        out
    }

    fn parse_generic_args(&mut self) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.expect(TokenKind::LBracket);
        while !self.check(TokenKind::RBracket) && !self.check(TokenKind::Eof) {
            let start = self.span_here();
            let kind = if self.eat(TokenKind::KwConst).is_some() {
                let e = self.parse_no_struct_expr();
                TypeArgKind::Const(e)
            } else {
                let t = self.parse_type();
                TypeArgKind::Type(t)
            };
            let end = self.prev_span();
            out.push(self.ast.add(NodeKind::TypeArg(kind), start.merge(end)));
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
        }
        self.expect(TokenKind::RBracket);
        out
    }

    fn parse_struct(&mut self, is_pub: bool, is_extern: bool) -> Option<NodeId> {
        let start = self.span_here();
        self.expect(TokenKind::KwStruct)?;
        let name = self.expect_ident();
        let generics = self.parse_generic_params();
        self.expect(TokenKind::LCurly);
        let mut fields = Vec::new();
        while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
            let before = self.pos;
            if let Some(f) = self.parse_field_decl() {
                fields.push(f);
            }
            if self.pos == before {
                self.advance();
            }
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
        }
        self.expect(TokenKind::RCurly);
        let end = self.prev_span();
        let span = start.merge(end);
        Some(self.ast.add(
            NodeKind::Struct(StructDecl { is_pub, is_extern, name, generics, fields, span }),
            span,
        ))
    }

    fn parse_field_decl(&mut self) -> Option<NodeId> {
        let start = self.span_here();
        let is_pub = self.eat(TokenKind::KwPub).is_some();
        if !self.check(TokenKind::Ident) && !self.check(TokenKind::KwSelf) {
            return None;
        }
        let name = if self.check(TokenKind::KwSelf) {
            let t = self.advance();
            Name::new("self", t.span)
        } else {
            self.expect_ident()
        };
        if self.expect(TokenKind::Colon).is_none() {
            self.synchronize_stmt();
            return None;
        }
        let ty = self.parse_type();
        let default = if self.eat(TokenKind::Eq).is_some() {
            Some(self.parse_expr())
        } else {
            None
        };
        let end = self.prev_span();
        Some(self.ast.add(
            NodeKind::Field(FieldDecl { is_pub, name, ty, default, span: start.merge(end) }),
            start.merge(end),
        ))
    }

    fn parse_enum(&mut self, is_pub: bool) -> Option<NodeId> {
        let start = self.span_here();
        self.expect(TokenKind::KwEnum)?;
        let name = self.expect_ident();
        let generics = self.parse_generic_params();
        self.expect(TokenKind::LCurly);
        let mut variants = Vec::new();
        while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
            let vstart = self.span_here();
            let vname = self.expect_ident();
            let fields = if self.eat(TokenKind::LParen).is_some() {
                let mut ts = Vec::new();
                while !self.check(TokenKind::RParen) && !self.check(TokenKind::Eof) {
                    ts.push(self.parse_type());
                    if self.eat(TokenKind::Comma).is_none() {
                        break;
                    }
                }
                self.expect(TokenKind::RParen);
                VariantFields::Tuple(ts)
            } else if self.eat(TokenKind::LCurly).is_some() {
                let mut fs = Vec::new();
                while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
                    if let Some(f) = self.parse_field_decl() {
                        fs.push(f);
                    }
                    if self.eat(TokenKind::Comma).is_none() {
                        break;
                    }
                }
                self.expect(TokenKind::RCurly);
                VariantFields::Struct(fs)
            } else {
                VariantFields::Unit
            };
            let vend = self.prev_span();
            variants.push(self.ast.add(
                NodeKind::Variant(VariantDecl {
                    name: vname,
                    fields,
                    span: vstart.merge(vend),
                }),
                vstart.merge(vend),
            ));
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
        }
        self.expect(TokenKind::RCurly);
        let end = self.prev_span();
        let span = start.merge(end);
        Some(self.ast.add(
            NodeKind::Enum(EnumDecl { is_pub, name, generics, variants, span }),
            span,
        ))
    }

    fn parse_impl(&mut self) -> Option<NodeId> {
        let start = self.span_here();
        self.expect(TokenKind::KwImpl)?;
        let generics = self.parse_generic_params();
        let type_path = self.parse_qual_ident();
        let type_args = if self.check(TokenKind::LBracket) {
            self.parse_generic_args()
        } else {
            Vec::new()
        };
        self.expect(TokenKind::LCurly);
        let mut methods = Vec::new();
        while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
            let before = self.pos;
            if self.check(TokenKind::KwFn)
                || self.check(TokenKind::KwPub)
                || self.check(TokenKind::KwPure)
                || self.check(TokenKind::KwSpec)
                || self.check(TokenKind::KwRecursive)
            {
                let is_pub = self.eat(TokenKind::KwPub).is_some();
                if let Some(m) = self.parse_fn_decl(is_pub, true) {
                    methods.push(m);
                }
            } else {
                self.error_here("expected method declaration in `impl` block");
                self.advance();
            }
            if self.pos == before {
                self.advance();
            }
        }
        self.expect(TokenKind::RCurly);
        let end = self.prev_span();
        let span = start.merge(end);
        Some(self.ast.add(
            NodeKind::Impl(ImplDecl { generics, type_path, type_args, methods, span }),
            span,
        ))
    }

    fn parse_type_alias(&mut self, is_pub: bool) -> Option<NodeId> {
        let start = self.span_here();
        self.expect(TokenKind::KwType)?;
        let name = self.expect_ident();
        let generics = self.parse_generic_params();
        self.expect(TokenKind::Eq);
        let ty = self.parse_type();
        self.expect(TokenKind::Semi);
        let end = self.prev_span();
        let span = start.merge(end);
        Some(self.ast.add(
            NodeKind::TypeAlias(TypeAliasDecl { is_pub, name, generics, ty, span }),
            span,
        ))
    }

    fn parse_qual_ident(&mut self) -> Vec<Name> {
        let mut path = vec![self.expect_contextual_name()];
        while self.check(TokenKind::ColonColon) {
            self.advance();
            path.push(self.expect_contextual_name());
        }
        path
    }

    /// Parse a function or method declaration. `allow_self` is true in impls.
    fn parse_fn_decl(&mut self, is_pub: bool, is_method: bool) -> Option<NodeId> {
        let start = self.span_here();
        let mut modifier = FnModifier::None;
        match self.peek_kind() {
            TokenKind::KwExtern => {
                let ms = self.advance().span;
                let abi = if self.check(TokenKind::StrLit) {
                    let t = self.advance();
                    Some(String::from_utf8_lossy(&decode_token_literal(
                        TokenKind::StrLit,
                        self.text(t.span),
                    ))
                    .into_owned())
                } else {
                    None
                };
                modifier = FnModifier::Extern(abi, ms);
            }
            TokenKind::KwExport => {
                let ms = self.advance().span;
                let abi = if self.check(TokenKind::StrLit) {
                    let t = self.advance();
                    Some(String::from_utf8_lossy(&decode_token_literal(
                        TokenKind::StrLit,
                        self.text(t.span),
                    ))
                    .into_owned())
                } else {
                    None
                };
                modifier = FnModifier::Export(abi, ms);
            }
            TokenKind::KwThread => {
                let ms = self.advance().span;
                modifier = FnModifier::Thread(ms);
            }
            _ => {}
        }
        let purity = if self.eat(TokenKind::KwPure).is_some() {
            Purity::Pure
        } else if self.eat(TokenKind::KwSpec).is_some() {
            Purity::Spec
        } else {
            Purity::Ordinary
        };
        let is_recursive = self.eat(TokenKind::KwRecursive).is_some();
        if self.expect(TokenKind::KwFn).is_none() {
            self.synchronize_item();
            return None;
        }
        let name = self.expect_ident();
        let generics = self.parse_generic_params();
        self.expect(TokenKind::LParen);
        let mut self_param = None;
        let mut params = Vec::new();
        if self.check(TokenKind::KwSelf)
            || (self.check(TokenKind::Amp)
                && (self.peek_at(1) == TokenKind::KwSelf
                    || (self.peek_at(1) == TokenKind::KwConst
                        && self.peek_at(2) == TokenKind::KwSelf)))
        {
            let sstart = self.span_here();
            let by_ref = self.eat(TokenKind::Amp).is_some();
            let is_const = self.eat(TokenKind::KwConst).is_some();
            let selftok = self.advance();
            let ty = if self.eat(TokenKind::Colon).is_some() {
                Some(self.parse_type())
            } else {
                None
            };
            let send = self.prev_span();
            self_param = Some(self.ast.add(
                NodeKind::SelfParam(SelfParam {
                    by_ref,
                    is_const,
                    ty,
                    span: sstart.merge(send),
                }),
                sstart.merge(send),
            ));
            let _ = selftok;
            if self.eat(TokenKind::Comma).is_some() {
                if !self.check(TokenKind::RParen) {
                    self.parse_param_list(&mut params);
                }
            }
        } else if !self.check(TokenKind::RParen) {
            self.parse_param_list(&mut params);
        }
        self.expect(TokenKind::RParen);
        let _ = is_method;
        let ret = if self.eat(TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let signature_span = start.merge(self.prev_span());
        let mut contracts = Vec::new();
        loop {
            match self.peek_kind() {
                TokenKind::KwRequires | TokenKind::KwEnsures | TokenKind::KwEnsuresErr => {
                    contracts.push(self.parse_contract_clause());
                }
                _ => break,
            }
        }
        let body = if self.check(TokenKind::LCurly) {
            let b = self.parse_block();
            FnBody::Block(b)
        } else if self.eat(TokenKind::Eq).is_some() {
            if self.check(TokenKind::StrLit) {
                let t = self.advance();
                let s = String::from_utf8_lossy(&decode_token_literal(
                    TokenKind::StrLit,
                    self.text(t.span),
                ))
                .into_owned();
                self.expect(TokenKind::Semi);
                FnBody::ExternString(s, t.span)
            } else {
                self.error_here("expected string literal after `=` in function body");
                self.expect(TokenKind::Semi);
                FnBody::None
            }
        } else {
            self.expect(TokenKind::Semi);
            FnBody::None
        };
        let end = self.prev_span();
        let span = start.merge(end);
        Some(self.ast.add(
            NodeKind::Fn(FnDecl {
                is_pub,
                modifier,
                purity,
                is_recursive,
                name,
                generics,
                self_param,
                params,
                ret,
                contracts,
                body,
                span,
                signature_span,
            }),
            span,
        ))
    }

    fn parse_param_list(&mut self, out: &mut Vec<NodeId>) {
        while !self.check(TokenKind::RParen) && !self.check(TokenKind::Eof) {
            let start = self.span_here();
            let is_var = self.eat(TokenKind::KwVar).is_some();
            let name = self.expect_ident();
            self.expect(TokenKind::Colon);
            let ty = self.parse_type();
            let default = if self.eat(TokenKind::Eq).is_some() {
                Some(self.parse_expr())
            } else {
                None
            };
            let end = self.prev_span();
            out.push(self.ast.add(
                NodeKind::Param(Param { is_var, name, ty, default, span: start.merge(end) }),
                start.merge(end),
            ));
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
        }
    }

    fn parse_contract_clause(&mut self) -> ContractClause {
        let kw = self.advance();
        let kind = match kw.kind {
            TokenKind::KwRequires => ContractKind::Requires,
            TokenKind::KwEnsures => ContractKind::Ensures,
            _ => ContractKind::EnsuresErr,
        };
        let target = if kind == ContractKind::EnsuresErr {
            if self.eat(TokenKind::Underscore).is_some() {
                Some(ErrorTarget::Any)
            } else {
                let tstart = self.span_here();
                let qual = self.parse_qual_ident();
                let variant = if self.eat(TokenKind::Dot).is_some() {
                    Some(self.expect_ident())
                } else {
                    None
                };
                let tend = self.prev_span();
                Some(ErrorTarget::Named { qual, variant, span: tstart.merge(tend) })
            }
        } else {
            None
        };
        if kind == ContractKind::EnsuresErr {
            self.expect(TokenKind::FatArrow);
        }
        let expr_start = self.span_here();
        let expr = self.parse_no_struct_expr();
        let expr_span = expr_start.merge(self.prev_span());
        let end = self.ast.span(expr);
        ContractClause {
            kind,
            target,
            expr,
            expr_span,
            span: kw.span.merge(end),
            keyword_span: kw.span,
        }
    }

    fn parse_extern_block(&mut self) -> Option<NodeId> {
        let start = self.span_here();
        self.expect(TokenKind::KwExtern)?;
        let abi = if self.check(TokenKind::StrLit) {
            let t = self.advance();
            Name::new(
                String::from_utf8_lossy(&decode_token_literal(TokenKind::StrLit, self.text(t.span))),
                t.span,
            )
        } else {
            self.error_here("expected string literal after `extern`");
            Name::new("", self.span_here())
        };
        self.expect(TokenKind::LCurly);
        let mut members = Vec::new();
        while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
            let before = self.pos;
            let mstart = self.span_here();
            let purity = if self.eat(TokenKind::KwPure).is_some() {
                Purity::Pure
            } else {
                Purity::Ordinary
            };
            if self.expect(TokenKind::KwFn).is_some() {
                let name = self.expect_ident();
                self.expect(TokenKind::LParen);
                let mut params = Vec::new();
                if !self.check(TokenKind::RParen) {
                    self.parse_param_list(&mut params);
                }
                self.expect(TokenKind::RParen);
                let ret = if self.eat(TokenKind::Arrow).is_some() {
                    Some(self.parse_type())
                } else {
                    None
                };
                let mut contracts = Vec::new();
                loop {
                    match self.peek_kind() {
                        TokenKind::KwRequires | TokenKind::KwEnsures | TokenKind::KwEnsuresErr => {
                            contracts.push(self.parse_contract_clause());
                        }
                        _ => break,
                    }
                }
                let body = if self.eat(TokenKind::Eq).is_some() {
                    if self.check(TokenKind::StrLit) {
                        let t = self.advance();
                        let s = String::from_utf8_lossy(&decode_token_literal(
                            TokenKind::StrLit,
                            self.text(t.span),
                        ))
                        .into_owned();
                        self.expect(TokenKind::Semi);
                        FnBody::ExternString(s, t.span)
                    } else {
                        self.error_here("expected string literal");
                        self.expect(TokenKind::Semi);
                        FnBody::None
                    }
                } else {
                    self.expect(TokenKind::Semi);
                    FnBody::None
                };
                let mend = self.prev_span();
                let span = mstart.merge(mend);
                members.push(self.ast.add(
                    NodeKind::Fn(FnDecl {
                        is_pub: false,
                        modifier: FnModifier::Extern(None, mstart),
                        purity,
                        is_recursive: false,
                        name,
                        generics: Vec::new(),
                        self_param: None,
                        params,
                        ret,
                        contracts,
                        body,
                        span,
                        signature_span: span,
                    }),
                    span,
                ));
            } else {
                self.error_here("expected `fn` in `extern` block");
                self.advance();
            }
            if self.pos == before {
                self.advance();
            }
        }
        self.expect(TokenKind::RCurly);
        let end = self.prev_span();
        let span = start.merge(end);
        Some(self.ast.add(
            NodeKind::ExternBlock(ExternBlock { abi, members, span }),
            span,
        ))
    }

    fn parse_global(&mut self, is_pub: bool) -> Option<NodeId> {
        let start = self.span_here();
        let kind = match self.advance().kind {
            TokenKind::KwLet => BindingKind::Let,
            TokenKind::KwVar => BindingKind::Var,
            _ => BindingKind::Const,
        };
        let name = self.expect_ident();
        let ty = if self.eat(TokenKind::Colon).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let init = if self.eat(TokenKind::Eq).is_some() {
            Some(self.parse_expr())
        } else {
            None
        };
        self.expect(TokenKind::Semi);
        let end = self.prev_span();
        let span = start.merge(end);
        Some(self.ast.add(
            NodeKind::Global(GlobalDecl { is_pub, kind, name, ty, init, span }),
            span,
        ))
    }

    // ------------------------------------------------------------------
    // Types
    // ------------------------------------------------------------------

    fn parse_type(&mut self) -> NodeId {
        let start = self.span_here();
        let first = self.parse_opt_type();
        if self.eat(TokenKind::Bang).is_some() {
            let second = self.parse_opt_type();
            let span = self.ast.span(first).merge(self.ast.span(second));
            return self.ast.add(
                NodeKind::Type(TypeNode::ErrorUnion { ok: first, err: second }),
                span,
            );
        }
        let _ = start;
        first
    }

    fn parse_opt_type(&mut self) -> NodeId {
        let inner = self.parse_prefix_type();
        if self.eat(TokenKind::Question).is_some() {
            let span = self.ast.span(inner).merge(self.prev_span());
            self.ast.add(NodeKind::Type(TypeNode::Optional { inner }), span)
        } else {
            inner
        }
    }

    fn parse_prefix_type(&mut self) -> NodeId {
        self.nested(Self::parse_prefix_type_inner)
    }

    fn parse_prefix_type_inner(&mut self) -> NodeId {
        let start = self.span_here();
        match self.peek_kind() {
            TokenKind::Amp => {
                self.advance();
                let is_const = self.eat(TokenKind::KwConst).is_some();
                let inner = self.parse_prefix_type();
                let span = start.merge(self.ast.span(inner));
                self.ast.add(NodeKind::Type(TypeNode::Ref { is_const, inner }), span)
            }
            TokenKind::LBracket => {
                self.advance();
                match self.peek_kind() {
                    TokenKind::RBracket => {
                        self.advance();
                        let elem = self.parse_prefix_type();
                        let span = start.merge(self.ast.span(elem));
                        self.ast.add(
                            NodeKind::Type(TypeNode::ArraySeq { elem, kind: SeqKind::Frozen }),
                            span,
                        )
                    }
                    TokenKind::Colon => {
                        self.advance();
                        self.expect(TokenKind::RBracket);
                        let is_const = self.eat(TokenKind::KwConst).is_some();
                        let inner = self.parse_prefix_type();
                        let span = start.merge(self.ast.span(inner));
                        self.ast.add(
                            NodeKind::Type(TypeNode::Slice { is_const, inner }),
                            span,
                        )
                    }
                    TokenKind::Plus => {
                        self.advance();
                        let grow_shrink = self.eat(TokenKind::Minus).is_some();
                        self.expect(TokenKind::RBracket);
                        let elem = self.parse_prefix_type();
                        let span = start.merge(self.ast.span(elem));
                        let kind = if grow_shrink { SeqKind::GrowShrink } else { SeqKind::Grow };
                        self.ast.add(
                            NodeKind::Type(TypeNode::ArraySeq { elem, kind }),
                            span,
                        )
                    }
                    TokenKind::DotDot => {
                        self.advance();
                        let len = if !self.check(TokenKind::RBracket) {
                            Some(self.parse_expr())
                        } else {
                            None
                        };
                        self.expect(TokenKind::RBracket);
                        let elem = self.parse_prefix_type();
                        let span = start.merge(self.ast.span(elem));
                        self.ast.add(
                            NodeKind::Type(TypeNode::ArraySeq {
                                elem,
                                kind: SeqKind::Bounded(len),
                            }),
                            span,
                        )
                    }
                    TokenKind::DotDotEq => {
                        self.advance();
                        let len = if !self.check(TokenKind::RBracket) {
                            Some(self.parse_expr())
                        } else {
                            None
                        };
                        self.expect(TokenKind::RBracket);
                        let elem = self.parse_prefix_type();
                        let span = start.merge(self.ast.span(elem));
                        self.ast.add(
                            NodeKind::Type(TypeNode::ArraySeq {
                                elem,
                                kind: SeqKind::Bounded(len),
                            }),
                            span,
                        )
                    }
                    _ => {
                        let elem = self.parse_type();
                        self.expect(TokenKind::Semi);
                        let len = self.parse_expr();
                        self.expect(TokenKind::RBracket);
                        let span = start.merge(self.prev_span());
                        self.ast.add(
                            NodeKind::Type(TypeNode::ArrayFixed { elem, len }),
                            span,
                        )
                    }
                }
            }
            _ => {
                let base = self.parse_base_type();
                if self.eat(TokenKind::At).is_some() {
                    let span = start.merge(self.prev_span());
                    self.ast.add(NodeKind::Type(TypeNode::Handle { inner: base }), span)
                } else {
                    base
                }
            }
        }
    }

    fn parse_base_type(&mut self) -> NodeId {
        let start = self.span_here();
        let prim = match self.peek_kind() {
            TokenKind::KwBool => Some(PrimTy::Bool),
            TokenKind::KwI8 => Some(PrimTy::I8),
            TokenKind::KwI16 => Some(PrimTy::I16),
            TokenKind::KwI32 => Some(PrimTy::I32),
            TokenKind::KwI64 => Some(PrimTy::I64),
            TokenKind::KwIsize => Some(PrimTy::Isize),
            TokenKind::KwU8 => Some(PrimTy::U8),
            TokenKind::KwU16 => Some(PrimTy::U16),
            TokenKind::KwU32 => Some(PrimTy::U32),
            TokenKind::KwU64 => Some(PrimTy::U64),
            TokenKind::KwUsize => Some(PrimTy::Usize),
            TokenKind::KwF32 => Some(PrimTy::F32),
            TokenKind::KwF64 => Some(PrimTy::F64),
            TokenKind::KwCPtr => Some(PrimTy::CPtr),
            TokenKind::KwNever => Some(PrimTy::Never),
            _ => None,
        };
        if let Some(p) = prim {
            let t = self.advance();
            return self.ast.add(NodeKind::Type(TypeNode::Prim(p)), t.span);
        }
        match self.peek_kind() {
            TokenKind::LCurly => {
                self.advance();
                let name = self.expect_ident();
                self.expect(TokenKind::Colon);
                let ty = self.parse_type();
                self.expect(TokenKind::Pipe);
                let pred_start = self.span_here();
                let pred = self.parse_no_struct_expr();
                let pred_span = pred_start.merge(self.prev_span());
                self.expect(TokenKind::RCurly);
                let span = start.merge(self.prev_span());
                self.ast.add(
                    NodeKind::Type(TypeNode::Refinement { name, ty, pred, pred_span }),
                    span,
                )
            }
            TokenKind::LParen => {
                self.advance();
                if self.eat(TokenKind::RParen).is_some() {
                    let span = start.merge(self.prev_span());
                    return self.ast.add(
                        NodeKind::Type(TypeNode::Tuple { elems: Vec::new() }),
                        span,
                    );
                }
                let first = self.parse_type();
                if self.eat(TokenKind::Comma).is_some() {
                    let mut elems = vec![first];
                    while !self.check(TokenKind::RParen) && !self.check(TokenKind::Eof) {
                        elems.push(self.parse_type());
                        if self.eat(TokenKind::Comma).is_none() {
                            break;
                        }
                    }
                    self.expect(TokenKind::RParen);
                    let span = start.merge(self.prev_span());
                    self.ast.add(NodeKind::Type(TypeNode::Tuple { elems }), span)
                } else {
                    self.expect(TokenKind::RParen);
                    first
                }
            }
            TokenKind::KwFn => self.parse_fn_type(),
            TokenKind::Ident => {
                let qual = self.parse_qual_ident();
                let args = if self.check(TokenKind::LBracket) {
                    self.parse_generic_args()
                } else {
                    Vec::new()
                };
                let var_mode = self.eat(TokenKind::DotDot).is_some();
                let span = start.merge(self.prev_span());
                self.ast.add(
                    NodeKind::Type(TypeNode::Path { qual, args, var_mode }),
                    span,
                )
            }
            _ => {
                let found = self.found_text();
                self.error(start, format!("expected type, found {}", found));
                self.ast.add(NodeKind::Type(TypeNode::Error), start)
            }
        }
    }

    fn parse_fn_type(&mut self) -> NodeId {
        let start = self.span_here();
        self.expect(TokenKind::KwFn);
        self.expect(TokenKind::LParen);
        let mut params = Vec::new();
        while !self.check(TokenKind::RParen) && !self.check(TokenKind::Eof) {
            params.push(self.parse_type());
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
        }
        self.expect(TokenKind::RParen);
        let ret = if self.eat(TokenKind::Arrow).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let span = start.merge(self.prev_span());
        self.ast.add(NodeKind::Type(TypeNode::Fn { params, ret }), span)
    }

    // ------------------------------------------------------------------
    // Patterns
    // ------------------------------------------------------------------

    fn parse_pattern(&mut self) -> NodeId {
        self.nested(Self::parse_pattern_inner)
    }

    fn parse_pattern_inner(&mut self) -> NodeId {
        let first = self.parse_single_pattern();
        if !self.check(TokenKind::Pipe) {
            return first;
        }
        let start = self.ast.span(first);
        let mut alts = vec![first];
        while self.eat(TokenKind::Pipe).is_some() {
            alts.push(self.parse_single_pattern());
        }
        let span = start.merge(self.prev_span());
        self.ast.add(NodeKind::Pattern(PatternKind::Or(alts)), span)
    }

    fn parse_pattern_list(&mut self, until: TokenKind) -> Vec<NodeId> {
        let mut out = Vec::new();
        while !self.check(until) && !self.check(TokenKind::Eof) {
            out.push(self.parse_pattern());
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
        }
        out
    }

    fn parse_single_pattern(&mut self) -> NodeId {
        let start = self.span_here();
        match self.peek_kind() {
            TokenKind::Underscore => {
                self.advance();
                self.ast.add(NodeKind::Pattern(PatternKind::Wildcard), start)
            }
            TokenKind::KwNull => {
                self.advance();
                self.ast.add(NodeKind::Pattern(PatternKind::Null), start)
            }
            TokenKind::KwTrue => {
                self.advance();
                self.ast.add(NodeKind::Pattern(PatternKind::Bool(true)), start)
            }
            TokenKind::KwFalse => {
                self.advance();
                self.ast.add(NodeKind::Pattern(PatternKind::Bool(false)), start)
            }
            TokenKind::Minus | TokenKind::IntLit => {
                let start_bound = self.parse_int_bound();
                let (end, inclusive) = self.parse_range_bound(|p| Some(p.parse_int_bound()));
                let span = start.merge(self.prev_span());
                self.ast.add(
                    NodeKind::Pattern(PatternKind::IntRange {
                        start: start_bound,
                        end,
                        inclusive,
                    }),
                    span,
                )
            }
            TokenKind::CharLit => {
                let t = self.advance();
                let start_val = decode_char_literal(self.text(t.span)).unwrap_or(0);
                let mut end = None;
                let mut inclusive = false;
                if self.check(TokenKind::DotDot) || self.check(TokenKind::DotDotEq) {
                    inclusive = self.advance().kind == TokenKind::DotDotEq;
                    if self.check(TokenKind::CharLit) {
                        let t2 = self.advance();
                        end = Some(decode_char_literal(self.text(t2.span)).unwrap_or(0));
                    } else {
                        self.error_here("expected character literal after range operator");
                    }
                }
                let span = start.merge(self.prev_span());
                self.ast.add(
                    NodeKind::Pattern(PatternKind::CharRange {
                        start: start_val,
                        end,
                        inclusive,
                    }),
                    span,
                )
            }
            TokenKind::StrLit | TokenKind::RawStrLit | TokenKind::MultiStrLit => {
                let t = self.advance();
                let bytes = decode_token_literal(t.kind, self.text(t.span));
                self.ast.add(NodeKind::Pattern(PatternKind::Str(bytes)), start)
            }
            TokenKind::LParen => {
                self.advance();
                if self.eat(TokenKind::RParen).is_some() {
                    let span = start.merge(self.prev_span());
                    return self.ast.add(
                        NodeKind::Pattern(PatternKind::Tuple(Vec::new())),
                        span,
                    );
                }
                let first = self.parse_pattern();
                if self.eat(TokenKind::Comma).is_some() {
                    let mut elems = vec![first];
                    while !self.check(TokenKind::RParen) && !self.check(TokenKind::Eof) {
                        elems.push(self.parse_pattern());
                        if self.eat(TokenKind::Comma).is_none() {
                            break;
                        }
                    }
                    self.expect(TokenKind::RParen);
                    let span = start.merge(self.prev_span());
                    self.ast.add(NodeKind::Pattern(PatternKind::Tuple(elems)), span)
                } else {
                    self.expect(TokenKind::RParen);
                    // Parenthesized pattern groups; return inner pattern.
                    first
                }
            }
            TokenKind::Ident => {
                let qual = self.parse_qual_ident();
                let variant = if self.eat(TokenKind::Dot).is_some() {
                    Some(self.expect_ident())
                } else {
                    None
                };
                let sub = if self.eat(TokenKind::LParen).is_some() {
                    let pats = self.parse_pattern_list(TokenKind::RParen);
                    self.expect(TokenKind::RParen);
                    PatternSub::Tuple(pats)
                } else if self.eat(TokenKind::LCurly).is_some() {
                    let (fields, rest) = self.parse_field_pat_list();
                    PatternSub::Struct { fields, rest }
                } else {
                    PatternSub::None
                };
                let span = start.merge(self.prev_span());
                self.ast.add(
                    NodeKind::Pattern(PatternKind::Path { qual, variant, sub }),
                    span,
                )
            }
            _ => {
                let found = self.found_text();
                self.error(start, format!("expected pattern, found {}", found));
                self.ast.add(NodeKind::Pattern(PatternKind::Error), start)
            }
        }
    }

    fn parse_int_bound(&mut self) -> IntBound {
        let neg = self.eat(TokenKind::Minus).is_some();
        if self.check(TokenKind::IntLit) {
            let t = self.advance();
            let value = match parse_int_literal(self.text(t.span)) {
                Ok(v) => v,
                Err(e) => {
                    self.error(t.span, e);
                    0
                }
            };
            IntBound { neg, value }
        } else {
            self.error_here("expected integer literal in pattern");
            IntBound { neg: false, value: 0 }
        }
    }

    fn parse_range_bound<T>(&mut self, mut parse_one: impl FnMut(&mut Self) -> Option<T>) -> (Option<T>, bool) {
        if self.check(TokenKind::DotDot) || self.check(TokenKind::DotDotEq) {
            let inclusive = self.advance().kind == TokenKind::DotDotEq;
            let end = parse_one(self);
            (end, inclusive)
        } else {
            (None, false)
        }
    }

    fn parse_field_pat_list(&mut self) -> (Vec<NodeId>, bool) {
        let mut fields = Vec::new();
        let mut rest = false;
        if self.eat(TokenKind::DotDot).is_some() {
            self.expect(TokenKind::RCurly);
            return (fields, true);
        }
        while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
            let fstart = self.span_here();
            let name = self.expect_ident();
            let pat = if self.eat(TokenKind::Colon).is_some() {
                Some(self.parse_pattern())
            } else {
                None
            };
            let fend = self.prev_span();
            fields.push(self.ast.add(
                NodeKind::FieldPat(FieldPat { name, pat, span: fstart.merge(fend) }),
                fstart.merge(fend),
            ));
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
            if self.eat(TokenKind::DotDot).is_some() {
                rest = true;
                break;
            }
        }
        self.expect(TokenKind::RCurly);
        (fields, rest)
    }

    // ------------------------------------------------------------------
    // Blocks and statements
    // ------------------------------------------------------------------

    fn parse_block(&mut self) -> NodeId {
        self.nested(Self::parse_block_inner)
    }

    fn parse_block_inner(&mut self) -> NodeId {
        let start = self.span_here();
        self.expect(TokenKind::LCurly);
        let mut stmts = Vec::new();
        let mut tail = None;
        while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
            if self.eat(TokenKind::Semi).is_some() {
                continue; // tolerate stray semicolons
            }
            let before = self.pos;
            match self.peek_kind() {
                TokenKind::KwLet | TokenKind::KwVar | TokenKind::KwConst => {
                    if let Some(s) = self.parse_let_stmt() {
                        stmts.push(s);
                    }
                }
                TokenKind::KwDefer => {
                    if let Some(s) = self.parse_defer_stmt() {
                        stmts.push(s);
                    }
                }
                TokenKind::KwGuard => {
                    if let Some(s) = self.parse_guard_stmt() {
                        stmts.push(s);
                    }
                }
                TokenKind::KwAssert => {
                    if let Some(s) = self.parse_assert_stmt() {
                        stmts.push(s);
                    }
                }
                k if Self::starts_block_ended(k) => {
                    let e = self.parse_control_expr();
                    if self.eat(TokenKind::Semi).is_some() {
                        stmts.push(self.make_expr_stmt(e, true));
                    } else if self.check(TokenKind::RCurly) {
                        tail = Some(e);
                        break;
                    } else {
                        stmts.push(self.make_expr_stmt(e, false));
                    }
                }
                _ => {
                    let e = self.parse_expr();
                    if self.is_assign_op(self.peek_kind()) {
                        let s = self.finish_assign_stmt(e, true);
                        stmts.push(s);
                    } else if self.eat(TokenKind::Semi).is_some() {
                        stmts.push(self.make_expr_stmt(e, true));
                    } else if self.check(TokenKind::RCurly) {
                        tail = Some(e);
                        break;
                    } else {
                        let found = self.found_text();
                        let sp = self.span_here();
                        self.error(sp, format!("expected `;` or `}}`, found {}", found));
                        self.synchronize_stmt();
                    }
                }
            }
            if self.pos == before {
                self.advance();
            }
        }
        self.expect(TokenKind::RCurly);
        let span = start.merge(self.prev_span());
        self.ast.add(NodeKind::Block(Block { stmts, tail, span }), span)
    }

    fn starts_block_ended(kind: TokenKind) -> bool {
        matches!(
            kind,
            TokenKind::KwIf
                | TokenKind::KwMatch
                | TokenKind::KwWhile
                | TokenKind::KwFor
                | TokenKind::KwLoop
                | TokenKind::KwBlock
                | TokenKind::LCurly
        )
    }

    fn make_expr_stmt(&mut self, expr: NodeId, has_semi: bool) -> NodeId {
        let span = self.ast.span(expr);
        let stmt = StmtKind::Expr { expr, has_semi, span };
        self.ast.add(NodeKind::Stmt(stmt), span)
    }

    fn is_assign_op(&self, kind: TokenKind) -> bool {
        matches!(
            kind,
            TokenKind::Eq
                | TokenKind::PlusEq
                | TokenKind::MinusEq
                | TokenKind::StarEq
                | TokenKind::SlashEq
                | TokenKind::PercentEq
                | TokenKind::AmpEq
                | TokenKind::PipeEq
                | TokenKind::CaretEq
                | TokenKind::ShlEq
                | TokenKind::ShrEq
        )
    }

    fn assign_op(kind: TokenKind) -> AssignOp {
        match kind {
            TokenKind::Eq => AssignOp::Eq,
            TokenKind::PlusEq => AssignOp::Add,
            TokenKind::MinusEq => AssignOp::Sub,
            TokenKind::StarEq => AssignOp::Mul,
            TokenKind::SlashEq => AssignOp::Div,
            TokenKind::PercentEq => AssignOp::Rem,
            TokenKind::AmpEq => AssignOp::BitAnd,
            TokenKind::PipeEq => AssignOp::BitOr,
            TokenKind::CaretEq => AssignOp::BitXor,
            TokenKind::ShlEq => AssignOp::Shl,
            _ => AssignOp::Shr,
        }
    }

    fn finish_assign_stmt(&mut self, lhs: NodeId, expect_semi: bool) -> NodeId {
        let op_tok = self.advance();
        let op = Self::assign_op(op_tok.kind);
        let rhs = self.parse_expr();
        if expect_semi {
            self.expect(TokenKind::Semi);
        }
        let span = self.ast.span(lhs).merge(self.prev_span());
        let stmt = StmtKind::Assign { lhs, op, rhs, op_span: op_tok.span, span };
        self.ast.add(NodeKind::Stmt(stmt), span)
    }

    fn parse_let_stmt(&mut self) -> Option<NodeId> {
        let start = self.span_here();
        let kind = match self.advance().kind {
            TokenKind::KwLet => BindingKind::Let,
            TokenKind::KwVar => BindingKind::Var,
            _ => BindingKind::Const,
        };
        let pat = self.parse_pattern();
        let ty = if self.eat(TokenKind::Colon).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let init = if self.eat(TokenKind::Eq).is_some() {
            Some(self.parse_expr())
        } else {
            None
        };
        self.expect(TokenKind::Semi);
        let span = start.merge(self.prev_span());
        Some(self.ast.add(
            NodeKind::Stmt(StmtKind::Let { kind, pat, ty, init, span }),
            span,
        ))
    }

    fn parse_defer_stmt(&mut self) -> Option<NodeId> {
        let start = self.span_here();
        self.expect(TokenKind::KwDefer);
        let body = if self.check(TokenKind::LCurly) {
            self.parse_block()
        } else {
            let e = self.parse_expr();
            let stmt = if self.is_assign_op(self.peek_kind()) {
                self.finish_assign_stmt(e, true)
            } else {
                self.expect(TokenKind::Semi);
                self.make_expr_stmt(e, true)
            };
            stmt
        };
        let span = start.merge(self.prev_span());
        Some(self.ast.add(NodeKind::Stmt(StmtKind::Defer { body, span }), span))
    }

    fn parse_guard_stmt(&mut self) -> Option<NodeId> {
        let start = self.span_here();
        self.expect(TokenKind::KwGuard);
        let kind = if self.eat(TokenKind::KwLet).is_some() {
            let pat = self.parse_pattern();
            self.expect(TokenKind::Eq);
            let expr = self.parse_no_struct_expr();
            self.expect(TokenKind::KwElse);
            let else_block = self.parse_block();
            GuardKind::Let { pat, expr, else_block }
        } else {
            let cond = self.parse_no_struct_expr();
            if self.eat(TokenKind::KwElse).is_some() {
                let else_block = self.parse_block();
                GuardKind::Expr { cond, else_block: Some(else_block), semi: false }
            } else {
                self.expect(TokenKind::Semi);
                GuardKind::Expr { cond, else_block: None, semi: true }
            }
        };
        let span = start.merge(self.prev_span());
        Some(self.ast.add(NodeKind::Stmt(StmtKind::Guard { kind, span }), span))
    }

    fn parse_assert_stmt(&mut self) -> Option<NodeId> {
        let start = self.span_here();
        self.expect(TokenKind::KwAssert);
        let cond = self.parse_expr();
        self.expect(TokenKind::Semi);
        let span = start.merge(self.prev_span());
        Some(self.ast.add(NodeKind::Stmt(StmtKind::Assert { cond, span }), span))
    }

    // ------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------

    fn parse_expr(&mut self) -> NodeId {
        self.parse_expr_mode(false)
    }

    fn parse_no_struct_expr(&mut self) -> NodeId {
        self.parse_expr_mode(true)
    }

    fn parse_expr_mode(&mut self, no_struct: bool) -> NodeId {
        self.nested(|p| p.parse_expr_inner(no_struct))
    }

    fn parse_expr_inner(&mut self, no_struct: bool) -> NodeId {
        if self.check(TokenKind::KwForall) || self.check(TokenKind::KwExists) {
            self.parse_quant(no_struct)
        } else {
            self.parse_coalesce(no_struct)
        }
    }

    fn parse_quant(&mut self, no_struct: bool) -> NodeId {
        let start = self.span_here();
        let is_forall = self.advance().kind == TokenKind::KwForall;
        let var = self.expect_ident();
        self.expect(TokenKind::KwIn);
        let lo = self.parse_coalesce(true);
        let (inclusive, _) = self.expect_range_op();
        let hi = self.parse_coalesce(true);
        self.expect(TokenKind::Colon);
        let body = self.parse_expr_mode(no_struct);
        let span = start.merge(self.ast.span(body));
        self.ast.add(
            NodeKind::Expr(ExprKind::Quant {
                is_forall,
                var,
                lo,
                hi,
                hi_inclusive: inclusive,
                body,
            }),
            span,
        )
    }

    fn expect_range_op(&mut self) -> (bool, Span) {
        if let Some(t) = self.eat(TokenKind::DotDot) {
            (false, t.span)
        } else if let Some(t) = self.eat(TokenKind::DotDotEq) {
            (true, t.span)
        } else {
            let found = self.found_text();
            let sp = self.span_here();
            self.error(sp, format!("expected `..` or `..=`, found {}", found));
            (false, sp)
        }
    }

    fn parse_coalesce(&mut self, no_struct: bool) -> NodeId {
        let lhs = self.parse_or(no_struct);
        if let Some(op) = self.eat(TokenKind::QQ) {
            let rhs = self.nested(|p| p.parse_coalesce(no_struct));
            let span = self.ast.span(lhs).merge(self.ast.span(rhs));
            return self.ast.add(
                NodeKind::Expr(ExprKind::Binary {
                    op: BinOp::Coalesce,
                    lhs,
                    rhs,
                    op_span: op.span,
                }),
                span,
            );
        }
        lhs
    }

    fn bin_node(&mut self, op: BinOp, lhs: NodeId, op_span: Span, rhs: NodeId) -> NodeId {
        let span = self.ast.span(lhs).merge(self.ast.span(rhs));
        self.ast.add(NodeKind::Expr(ExprKind::Binary { op, lhs, rhs, op_span }), span)
    }

    fn parse_or(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_and(ns);
        while let Some(op) = self.eat(TokenKind::OrOr) {
            let rhs = self.parse_and(ns);
            lhs = self.bin_node(BinOp::Or, lhs, op.span, rhs);
        }
        lhs
    }

    fn parse_and(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_eq(ns);
        while let Some(op) = self.eat(TokenKind::AndAnd) {
            let rhs = self.parse_eq(ns);
            lhs = self.bin_node(BinOp::And, lhs, op.span, rhs);
        }
        lhs
    }

    fn parse_eq(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_rel(ns);
        let mut seen = false;
        while self.check(TokenKind::EqEq) || self.check(TokenKind::BangEq) {
            let op = self.advance();
            let rhs = self.parse_rel(ns);
            if seen {
                self.error(
                    op.span,
                    "equality operators are non-associative; parenthesize the comparison",
                );
            }
            seen = true;
            let bop = if op.kind == TokenKind::EqEq { BinOp::Eq } else { BinOp::Ne };
            lhs = self.bin_node(bop, lhs, op.span, rhs);
        }
        lhs
    }

    fn parse_rel(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_bitor(ns);
        let mut seen = false;
        while matches!(
            self.peek_kind(),
            TokenKind::Lt | TokenKind::Le | TokenKind::Gt | TokenKind::Ge
        ) {
            let op = self.advance();
            let rhs = self.parse_bitor(ns);
            if seen {
                self.error(
                    op.span,
                    "relational operators are non-associative; parenthesize the comparison",
                );
            }
            seen = true;
            let bop = match op.kind {
                TokenKind::Lt => BinOp::Lt,
                TokenKind::Le => BinOp::Le,
                TokenKind::Gt => BinOp::Gt,
                _ => BinOp::Ge,
            };
            lhs = self.bin_node(bop, lhs, op.span, rhs);
        }
        lhs
    }

    fn parse_bitor(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_bitxor(ns);
        while let Some(op) = self.eat(TokenKind::Pipe) {
            let rhs = self.parse_bitxor(ns);
            lhs = self.bin_node(BinOp::BitOr, lhs, op.span, rhs);
        }
        lhs
    }

    fn parse_bitxor(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_bitand(ns);
        while let Some(op) = self.eat(TokenKind::Caret) {
            let rhs = self.parse_bitand(ns);
            lhs = self.bin_node(BinOp::BitXor, lhs, op.span, rhs);
        }
        lhs
    }

    fn parse_bitand(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_shift(ns);
        while let Some(op) = self.eat(TokenKind::Amp) {
            let rhs = self.parse_shift(ns);
            lhs = self.bin_node(BinOp::BitAnd, lhs, op.span, rhs);
        }
        lhs
    }

    fn parse_shift(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_add(ns);
        while self.check(TokenKind::Shl) || self.check(TokenKind::Shr) {
            let op = self.advance();
            let rhs = self.parse_add(ns);
            let bop = if op.kind == TokenKind::Shl { BinOp::Shl } else { BinOp::Shr };
            lhs = self.bin_node(bop, lhs, op.span, rhs);
        }
        lhs
    }

    fn parse_add(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_mul(ns);
        loop {
            let op = match self.peek_kind() {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                TokenKind::PlusWrap => BinOp::AddWrap,
                TokenKind::MinusWrap => BinOp::SubWrap,
                _ => break,
            };
            let t = self.advance();
            let rhs = self.parse_mul(ns);
            lhs = self.bin_node(op, lhs, t.span, rhs);
        }
        lhs
    }

    fn parse_mul(&mut self, ns: bool) -> NodeId {
        let mut lhs = self.parse_cast(ns);
        loop {
            let op = match self.peek_kind() {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Rem,
                TokenKind::StarWrap => BinOp::MulWrap,
                _ => break,
            };
            let t = self.advance();
            let rhs = self.parse_cast(ns);
            lhs = self.bin_node(op, lhs, t.span, rhs);
        }
        lhs
    }

    fn parse_cast(&mut self, ns: bool) -> NodeId {
        let mut expr = self.parse_unary(ns);
        loop {
            let kind = match self.peek_kind() {
                TokenKind::KwAs => CastKind::Checked,
                TokenKind::KwAsBang => CastKind::Unchecked,
                _ => break,
            };
            self.advance();
            let ty = self.parse_cast_target_type();
            let span = self.ast.span(expr).merge(self.ast.span(ty));
            expr = self.ast.add(
                NodeKind::Expr(ExprKind::Cast { expr, ty, kind }),
                span,
            );
        }
        expr
    }

    fn parse_cast_target_type(&mut self) -> NodeId {
        let start = self.span_here();
        let prim = match self.peek_kind() {
            TokenKind::KwBool => Some(PrimTy::Bool),
            TokenKind::KwI8 => Some(PrimTy::I8),
            TokenKind::KwI16 => Some(PrimTy::I16),
            TokenKind::KwI32 => Some(PrimTy::I32),
            TokenKind::KwI64 => Some(PrimTy::I64),
            TokenKind::KwIsize => Some(PrimTy::Isize),
            TokenKind::KwU8 => Some(PrimTy::U8),
            TokenKind::KwU16 => Some(PrimTy::U16),
            TokenKind::KwU32 => Some(PrimTy::U32),
            TokenKind::KwU64 => Some(PrimTy::U64),
            TokenKind::KwUsize => Some(PrimTy::Usize),
            TokenKind::KwF32 => Some(PrimTy::F32),
            TokenKind::KwF64 => Some(PrimTy::F64),
            TokenKind::KwCPtr => Some(PrimTy::CPtr),
            TokenKind::KwNever => Some(PrimTy::Never),
            _ => None,
        };
        if let Some(p) = prim {
            let t = self.advance();
            return self.ast.add(NodeKind::Type(TypeNode::Prim(p)), t.span);
        }
        if self.check(TokenKind::LCurly) {
            self.advance();
            let name = self.expect_ident();
            self.expect(TokenKind::Colon);
            let ty = self.parse_type();
            self.expect(TokenKind::Pipe);
            let pred_start = self.span_here();
            let pred = self.parse_no_struct_expr();
            let pred_span = pred_start.merge(self.prev_span());
            self.expect(TokenKind::RCurly);
            let span = start.merge(self.prev_span());
            return self.ast.add(
                NodeKind::Type(TypeNode::Refinement { name, ty, pred, pred_span }),
                span,
            );
        }
        if self.check(TokenKind::Ident) {
            let qual = self.parse_qual_ident();
            let args = if self.check(TokenKind::LBracket) {
                self.parse_generic_args()
            } else {
                Vec::new()
            };
            let span = start.merge(self.prev_span());
            return self.ast.add(
                NodeKind::Type(TypeNode::Path { qual, args, var_mode: false }),
                span,
            );
        }
        let found = self.found_text();
        self.error(start, format!("expected cast target type, found {}", found));
        self.ast.add(NodeKind::Type(TypeNode::Error), start)
    }

    fn parse_unary(&mut self, ns: bool) -> NodeId {
        let op = match self.peek_kind() {
            TokenKind::Minus => Some(UnaryOp::Neg),
            TokenKind::Bang => Some(UnaryOp::Not),
            TokenKind::Tilde => Some(UnaryOp::BitNot),
            TokenKind::Star => Some(UnaryOp::Deref),
            TokenKind::Amp => Some(UnaryOp::Addr),
            _ => None,
        };
        if let Some(mut op) = op {
            let t = self.advance();
            if op == UnaryOp::Addr && self.eat(TokenKind::KwConst).is_some() {
                op = UnaryOp::AddrConst;
            }
            let inner = self.nested(|p| p.parse_unary(ns));
            let span = t.span.merge(self.ast.span(inner));
            return self.ast.add(
                NodeKind::Expr(ExprKind::Unary { op, expr: inner }),
                span,
            );
        }
        self.parse_postfix(ns)
    }

    fn parse_postfix(&mut self, ns: bool) -> NodeId {
        let mut expr = self.parse_primary(ns);
        loop {
            match self.peek_kind() {
                TokenKind::LParen => {
                    let args = self.parse_arg_list();
                    let span = self.ast.span(expr).merge(self.prev_span());
                    expr = self.ast.add(NodeKind::Expr(ExprKind::Call { callee: expr, args }), span);
                }
                TokenKind::LBracket => {
                    self.advance();
                    let node = self.parse_index_or_slice(expr);
                    expr = node;
                }
                TokenKind::Dot => {
                    self.advance();
                    match self.peek_kind() {
                        TokenKind::LBracket => {
                            let args = self.parse_generic_args();
                            let base_span = self.ast.span(expr).merge(self.prev_span());
                            if self.check(TokenKind::LParen) {
                                let cargs = self.parse_arg_list();
                                let call_span = base_span.merge(self.prev_span());
                                let callee = self.ast.add(
                                    NodeKind::Expr(ExprKind::TypeApply { base: expr, args }),
                                    base_span,
                                );
                                expr = self.ast.add(
                                    NodeKind::Expr(ExprKind::Call { callee, args: cargs }),
                                    call_span,
                                );
                            } else if self.check(TokenKind::LCurly) && !ns {
                                expr = self.finish_struct_lit_after_path(expr, args);
                            } else {
                                expr = self.ast.add(
                                    NodeKind::Expr(ExprKind::TypeApply { base: expr, args }),
                                    base_span,
                                );
                            }
                        }
                        TokenKind::IntLit => {
                            let t = self.advance();
                            let idx = parse_int_literal(self.text(t.span)).unwrap_or(0) as u32;
                            let span = self.ast.span(expr).merge(t.span);
                            expr = self.ast.add(
                                NodeKind::Expr(ExprKind::TupleIndex { base: expr, index: idx }),
                                span,
                            );
                        }
                        TokenKind::FloatLit => {
                            let t = self.advance();
                            let raw = self.text(t.span);
                            let mut parts = raw.split('.');
                            let a = parts.next().unwrap_or("");
                            let b = parts.next().unwrap_or("");
                            let valid = parts.next().is_none()
                                && !a.is_empty()
                                && !b.is_empty()
                                && a.chars().all(|c| c.is_ascii_digit())
                                && b.chars().all(|c| c.is_ascii_digit());
                            if valid {
                                let i1: u32 = a.parse().unwrap_or(0);
                                let i2: u32 = b.parse().unwrap_or(0);
                                let span = self.ast.span(expr).merge(t.span);
                                let e1 = self.ast.add(
                                    NodeKind::Expr(ExprKind::TupleIndex {
                                        base: expr,
                                        index: i1,
                                    }),
                                    span,
                                );
                                expr = self.ast.add(
                                    NodeKind::Expr(ExprKind::TupleIndex { base: e1, index: i2 }),
                                    span,
                                );
                            } else {
                                self.error(
                                    t.span,
                                    "invalid tuple index; expected `.digits.digits`",
                                );
                                expr = self.ast.add(NodeKind::ErrorExpr, t.span);
                            }
                        }
                        TokenKind::Ident => {
                            let name = self.expect_ident();
                            let fspan = self.ast.span(expr).merge(name.span);
                            let mut node = self.ast.add(
                                NodeKind::Expr(ExprKind::Field { base: expr, name }),
                                fspan,
                            );
                            // Optional `.[T]` on the field (generic method call).
                            if self.check(TokenKind::Dot) && self.peek_at(1) == TokenKind::LBracket
                            {
                                self.advance();
                                let targs = self.parse_generic_args();
                                let span = self.ast.span(node).merge(self.prev_span());
                                node = self.ast.add(
                                    NodeKind::Expr(ExprKind::TypeApply { base: node, args: targs }),
                                    span,
                                );
                            }
                            if self.check(TokenKind::LParen) {
                                let args = self.parse_arg_list();
                                let span = self.ast.span(node).merge(self.prev_span());
                                expr = self.ast.add(
                                    NodeKind::Expr(ExprKind::Call { callee: node, args }),
                                    span,
                                );
                            } else if self.check(TokenKind::LCurly) && !ns {
                                // Enum variant struct literal `Enum.Variant { ... }`
                                expr = self.finish_struct_lit_after_path(node, Vec::new());
                            } else {
                                expr = node;
                            }
                        }
                        _ => {
                            let found = self.found_text();
                            let sp = self.span_here();
                            self.error(sp, format!("expected field, method, tuple index, or generic arguments after `.`, found {}", found));
                            expr = self.ast.add(NodeKind::ErrorExpr, sp);
                        }
                    }
                }
                TokenKind::Question => {
                    let t = self.advance();
                    let span = self.ast.span(expr).merge(t.span);
                    expr = self.ast.add(NodeKind::Expr(ExprKind::Try(expr)), span);
                }
                TokenKind::Bang => {
                    let t = self.advance();
                    let span = self.ast.span(expr).merge(t.span);
                    expr = self.ast.add(NodeKind::Expr(ExprKind::Bang(expr)), span);
                }
                _ => break,
            }
        }
        expr
    }

    fn finish_struct_lit_after_path(&mut self, base: NodeId, mut args: Vec<NodeId>) -> NodeId {
        // Allowed shapes: Path or Field{base: Path, name} for `Enum.Variant { .. }`.
        let (qual, base_args) = match self.ast.expr(base) {
            ExprKind::Path { qual, args: pa } => (qual.clone(), pa.clone()),
            ExprKind::Field { base: inner, name } => match self.ast.expr(*inner) {
                ExprKind::Path { qual, args: pa } => {
                    let mut q = qual.clone();
                    q.push(name.clone());
                    (q, pa.clone())
                }
                _ => {
                    let sp = self.span_here();
                    self.error(sp, "struct literal requires a type path");
                    return self.ast.add(NodeKind::ErrorExpr, sp);
                }
            },
            ExprKind::TypeApply { base: inner, args: ta } => match self.ast.expr(*inner) {
                ExprKind::Path { qual, .. } => {
                    for a in ta {
                        args.push(*a);
                    }
                    (qual.clone(), Vec::new())
                }
                ExprKind::Field { base: pbase, name } => match self.ast.expr(*pbase) {
                    ExprKind::Path { qual, .. } => {
                        let mut q = qual.clone();
                        q.push(name.clone());
                        for a in ta {
                            args.push(*a);
                        }
                        (q, Vec::new())
                    }
                    _ => {
                        let sp = self.span_here();
                        self.error(sp, "struct literal requires a type path");
                        return self.ast.add(NodeKind::ErrorExpr, sp);
                    }
                },
                _ => {
                    let sp = self.span_here();
                    self.error(sp, "struct literal requires a type path");
                    return self.ast.add(NodeKind::ErrorExpr, sp);
                }
            },
            _ => {
                let sp = self.span_here();
                self.error(sp, "struct literal requires a type path");
                return self.ast.add(NodeKind::ErrorExpr, sp);
            }
        };
        if args.is_empty() && !base_args.is_empty() {
            args = base_args;
        }
        let (fields, rest, end) = self.parse_struct_lit_body();
        let start = self.ast.span(base);
        let span = start.merge(end);
        self.ast.add(
            NodeKind::Expr(ExprKind::StructLit { qual, args, fields, rest }),
            span,
        )
    }

    fn parse_index_or_slice(&mut self, base: NodeId) -> NodeId {
        // `[` already consumed
        if self.check(TokenKind::DotDot) || self.check(TokenKind::DotDotEq) {
            let inclusive = self.advance().kind == TokenKind::DotDotEq;
            let hi = if !self.check(TokenKind::RBracket) {
                Some(self.parse_expr())
            } else {
                None
            };
            self.expect(TokenKind::RBracket);
            let span = self.ast.span(base).merge(self.prev_span());
            return self.ast.add(
                NodeKind::Expr(ExprKind::Slice { base, lo: None, hi, inclusive }),
                span,
            );
        }
        let first = self.parse_expr();
        if self.check(TokenKind::DotDot) || self.check(TokenKind::DotDotEq) {
            let inclusive = self.advance().kind == TokenKind::DotDotEq;
            let hi = if !self.check(TokenKind::RBracket) {
                Some(self.parse_expr())
            } else {
                None
            };
            self.expect(TokenKind::RBracket);
            let span = self.ast.span(base).merge(self.prev_span());
            return self.ast.add(
                NodeKind::Expr(ExprKind::Slice {
                    base,
                    lo: Some(first),
                    hi,
                    inclusive,
                }),
                span,
            );
        }
        self.expect(TokenKind::RBracket);
        let span = self.ast.span(base).merge(self.prev_span());
        self.ast.add(NodeKind::Expr(ExprKind::Index { base, index: first }), span)
    }

    fn parse_arg_list(&mut self) -> Vec<NodeId> {
        self.expect(TokenKind::LParen);
        let mut args = Vec::new();
        while !self.check(TokenKind::RParen) && !self.check(TokenKind::Eof) {
            args.push(self.parse_expr());
            if self.eat(TokenKind::Comma).is_none() {
                break;
            }
        }
        self.expect(TokenKind::RParen);
        args
    }

    fn parse_primary(&mut self, ns: bool) -> NodeId {
        let start = self.span_here();
        match self.peek_kind() {
            TokenKind::IntLit => {
                let t = self.advance();
                let raw = self.text(t.span).to_string();
                let value = match parse_int_literal(&raw) {
                    Ok(v) => v,
                    Err(e) => {
                        self.error(t.span, e);
                        0
                    }
                };
                self.ast.add(NodeKind::Expr(ExprKind::IntLit { value, raw }), t.span)
            }
            TokenKind::FloatLit => {
                let t = self.advance();
                let raw = self.text(t.span);
                let v = match parse_float_literal(raw) {
                    Ok(v) => v,
                    Err(e) => {
                        self.error(t.span, e);
                        0.0
                    }
                };
                self.ast.add(NodeKind::Expr(ExprKind::FloatLit(v)), t.span)
            }
            TokenKind::CharLit => {
                let t = self.advance();
                let v = match decode_char_literal(self.text(t.span)) {
                    Ok(v) => v,
                    Err(e) => {
                        self.error(t.span, e);
                        0
                    }
                };
                self.ast.add(NodeKind::Expr(ExprKind::CharLit(v)), t.span)
            }
            TokenKind::StrLit | TokenKind::RawStrLit | TokenKind::MultiStrLit => {
                let t = self.advance();
                let bytes = decode_token_literal(t.kind, self.text(t.span));
                self.ast.add(NodeKind::Expr(ExprKind::StrLit(bytes)), t.span)
            }
            TokenKind::KwTrue => {
                self.advance();
                self.ast.add(NodeKind::Expr(ExprKind::BoolLit(true)), start)
            }
            TokenKind::KwFalse => {
                self.advance();
                self.ast.add(NodeKind::Expr(ExprKind::BoolLit(false)), start)
            }
            TokenKind::KwNull => {
                self.advance();
                self.ast.add(NodeKind::Expr(ExprKind::NullLit), start)
            }
            TokenKind::KwSelf => {
                self.advance();
                self.ast.add(NodeKind::Expr(ExprKind::SelfExpr), start)
            }
            TokenKind::Ident | TokenKind::KwThread => {
                let qual = self.parse_qual_ident();
                if self.check(TokenKind::LCurly) && !ns {
                    let (fields, rest, end) = self.parse_struct_lit_body();
                    let span = start.merge(end);
                    self.ast.add(
                        NodeKind::Expr(ExprKind::StructLit {
                            qual,
                            args: Vec::new(),
                            fields,
                            rest,
                        }),
                        span,
                    )
                } else {
                    let span = start.merge(self.prev_span());
                    self.ast.add(
                        NodeKind::Expr(ExprKind::Path { qual, args: Vec::new() }),
                        span,
                    )
                }
            }
            TokenKind::LParen => {
                self.advance();
                if self.eat(TokenKind::RParen).is_some() {
                    let span = start.merge(self.prev_span());
                    return self.ast.add(NodeKind::Expr(ExprKind::Tuple(Vec::new())), span);
                }
                let first = self.parse_expr();
                if self.eat(TokenKind::Comma).is_some() {
                    let mut elems = vec![first];
                    while !self.check(TokenKind::RParen) && !self.check(TokenKind::Eof) {
                        elems.push(self.parse_expr());
                        if self.eat(TokenKind::Comma).is_none() {
                            break;
                        }
                    }
                    self.expect(TokenKind::RParen);
                    let span = start.merge(self.prev_span());
                    self.ast.add(NodeKind::Expr(ExprKind::Tuple(elems)), span)
                } else {
                    self.expect(TokenKind::RParen);
                    first
                }
            }
            TokenKind::LBracket => {
                self.advance();
                if self.eat(TokenKind::RBracket).is_some() {
                    let span = start.merge(self.prev_span());
                    return self.ast.add(
                        NodeKind::Expr(ExprKind::ArrayLit(ArrayElems::List(Vec::new()))),
                        span,
                    );
                }
                let first = self.parse_expr();
                if self.eat(TokenKind::Semi).is_some() {
                    let count = self.parse_expr();
                    self.expect(TokenKind::RBracket);
                    let span = start.merge(self.prev_span());
                    self.ast.add(
                        NodeKind::Expr(ExprKind::ArrayLit(ArrayElems::Repeat(first, count))),
                        span,
                    )
                } else {
                    let mut elems = vec![first];
                    while self.eat(TokenKind::Comma).is_some() {
                        if self.check(TokenKind::RBracket) {
                            break;
                        }
                        elems.push(self.parse_expr());
                    }
                    self.expect(TokenKind::RBracket);
                    let span = start.merge(self.prev_span());
                    self.ast.add(
                        NodeKind::Expr(ExprKind::ArrayLit(ArrayElems::List(elems))),
                        span,
                    )
                }
            }
            TokenKind::Pipe | TokenKind::OrOr => {
                let mut params = Vec::new();
                if self.eat(TokenKind::OrOr).is_none() {
                    self.advance(); // opening '|'
                    while !self.check(TokenKind::Pipe) && !self.check(TokenKind::Eof) {
                        let pstart = self.span_here();
                        let name = self.expect_ident();
                        let ty = if self.eat(TokenKind::Colon).is_some() {
                            Some(self.parse_type())
                        } else {
                            None
                        };
                        let pend = self.prev_span();
                        params.push(self.ast.add(
                            NodeKind::ClosureParam(ClosureParam { name, ty, span: pstart.merge(pend) }),
                            pstart.merge(pend),
                        ));
                        if self.eat(TokenKind::Comma).is_none() {
                            break;
                        }
                    }
                    self.expect(TokenKind::Pipe);
                }
                let body = self.parse_expr();
                let span = start.merge(self.ast.span(body));
                self.ast.add(NodeKind::Expr(ExprKind::Closure { params, body }), span)
            }
            TokenKind::KwIf => self.parse_if(),
            TokenKind::KwMatch => self.parse_match(),
            TokenKind::KwWhile => self.parse_while(),
            TokenKind::KwFor => self.parse_for(),
            TokenKind::KwLoop => {
                self.advance();
                let body = self.parse_block();
                let span = start.merge(self.ast.span(body));
                self.ast.add(NodeKind::Expr(ExprKind::Loop { body }), span)
            }
            TokenKind::KwBlock => {
                self.advance();
                let body = self.parse_block();
                let span = start.merge(self.ast.span(body));
                self.ast.add(NodeKind::Expr(ExprKind::Block(body)), span)
            }
            TokenKind::LCurly => {
                let body = self.parse_block();
                let span = self.ast.span(body);
                self.ast.add(NodeKind::Expr(ExprKind::Block(body)), span)
            }
            TokenKind::KwReturn | TokenKind::KwBail | TokenKind::KwBreak | TokenKind::KwContinue => {
                self.parse_jump()
            }
            TokenKind::KwCopy => {
                self.advance();
                self.expect(TokenKind::LParen);
                let e = self.parse_expr();
                self.expect(TokenKind::RParen);
                let span = start.merge(self.prev_span());
                self.ast.add(NodeKind::Expr(ExprKind::Builtin(Builtin::Copy(e))), span)
            }
            TokenKind::KwDefault => {
                self.advance();
                self.expect(TokenKind::Dot);
                let type_args = self.parse_generic_args();
                self.expect(TokenKind::LParen);
                self.expect(TokenKind::RParen);
                let span = start.merge(self.prev_span());
                self.ast.add(
                    NodeKind::Expr(ExprKind::Builtin(Builtin::Default { type_args })),
                    span,
                )
            }
            TokenKind::KwSizeof => {
                self.advance();
                self.expect(TokenKind::LParen);
                let ty = self.parse_type();
                self.expect(TokenKind::RParen);
                let span = start.merge(self.prev_span());
                self.ast.add(NodeKind::Expr(ExprKind::Builtin(Builtin::Sizeof(ty))), span)
            }
            TokenKind::KwSpawn | TokenKind::KwSpawnContained => {
                let contained = self.advance().kind == TokenKind::KwSpawnContained;
                let func = self.parse_qual_ident();
                let mut type_args = Vec::new();
                if self.eat(TokenKind::Dot).is_some() {
                    type_args = self.parse_generic_args();
                }
                let args = if self.check(TokenKind::LParen) {
                    self.parse_arg_list()
                } else {
                    self.error_here("expected `(` after spawn target");
                    Vec::new()
                };
                let span = start.merge(self.prev_span());
                self.ast.add(
                    NodeKind::Expr(ExprKind::Builtin(Builtin::Spawn {
                        contained,
                        func,
                        type_args,
                        args,
                    })),
                    span,
                )
            }
            _ => {
                let found = self.found_text();
                self.error(start, format!("expected expression, found {}", found));
                self.ast.add(NodeKind::ErrorExpr, start)
            }
        }
    }

    fn parse_jump(&mut self) -> NodeId {
        let start = self.span_here();
        match self.advance().kind {
            TokenKind::KwReturn => {
                let e = if self.can_start_optional_expr() {
                    Some(self.parse_expr())
                } else {
                    None
                };
                let span = start.merge(self.prev_span());
                self.ast.add(NodeKind::Expr(ExprKind::Return(e)), span)
            }
            TokenKind::KwBreak => {
                let e = if self.can_start_optional_expr() {
                    Some(self.parse_expr())
                } else {
                    None
                };
                let span = start.merge(self.prev_span());
                self.ast.add(NodeKind::Expr(ExprKind::Break(e)), span)
            }
            TokenKind::KwContinue => {
                self.ast.add(NodeKind::Expr(ExprKind::Continue), start)
            }
            TokenKind::KwBail => {
                let expr = self.parse_expr();
                if self.is_ident_text("to") {
                    self.advance();
                } else {
                    let found = self.found_text();
                    let sp = self.span_here();
                    self.error(sp, format!("expected `to` after `bail` expression, found {}", found));
                }
                let tstart = self.span_here();
                let target = self.parse_qual_ident();
                let tend = self.prev_span();
                let span = start.merge(tend);
                self.ast.add(
                    NodeKind::Expr(ExprKind::Bail {
                        expr,
                        target,
                        target_span: tstart.merge(tend),
                    }),
                    span,
                )
            }
            _ => unreachable!(),
        }
    }

    fn can_start_optional_expr(&self) -> bool {
        !matches!(
            self.peek_kind(),
            TokenKind::Semi
                | TokenKind::RCurly
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::Comma
                | TokenKind::Eof
                | TokenKind::KwElse
        )
    }

    fn parse_if(&mut self) -> NodeId {
        let start = self.span_here();
        self.advance(); // if
        let (let_pat, cond) = if self.eat(TokenKind::KwLet).is_some() {
            let pat = self.parse_pattern();
            self.expect(TokenKind::Eq);
            let cond = self.parse_no_struct_expr();
            (Some(pat), cond)
        } else {
            (None, self.parse_no_struct_expr())
        };
        let then_block = self.parse_block();
        let else_branch = if self.eat(TokenKind::KwElse).is_some() {
            if self.check(TokenKind::KwIf) {
                Some(self.nested(Self::parse_if))
            } else {
                Some(self.parse_block())
            }
        } else {
            None
        };
        let span = start.merge(self.prev_span());
        self.ast.add(
            NodeKind::Expr(ExprKind::If { let_pat, cond, then_block, else_branch }),
            span,
        )
    }

    fn parse_match(&mut self) -> NodeId {
        let start = self.span_here();
        self.advance(); // match
        let scrut = self.parse_no_struct_expr();
        self.expect(TokenKind::LCurly);
        let mut arms = Vec::new();
        while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
            let astart = self.span_here();
            let pat = self.parse_pattern();
            let guard = if self.eat(TokenKind::KwIf).is_some() {
                Some(self.parse_expr())
            } else {
                None
            };
            self.expect(TokenKind::FatArrow);
            let body = self.parse_expr();
            let aend = self.prev_span();
            arms.push(self.ast.add(
                NodeKind::MatchArm(MatchArm {
                    pat,
                    guard,
                    body,
                    span: astart.merge(aend),
                }),
                astart.merge(aend),
            ));
            if self.eat(TokenKind::Comma).is_some() {
                continue;
            }
            if self.check(TokenKind::RCurly) {
                break;
            }
            let found = self.found_text();
            let sp = self.span_here();
            self.error(sp, format!("expected `,` between match arms, found {}", found));
            // recovery: skip to comma or closing brace
            while !self.check(TokenKind::Comma)
                && !self.check(TokenKind::RCurly)
                && !self.check(TokenKind::Eof)
            {
                self.advance();
            }
            let _ = self.eat(TokenKind::Comma);
        }
        self.expect(TokenKind::RCurly);
        let span = start.merge(self.prev_span());
        self.ast.add(NodeKind::Expr(ExprKind::Match { scrut, arms }), span)
    }

    fn parse_loop_contracts(&mut self) -> Vec<LoopContract> {
        let mut out = Vec::new();
        loop {
            let kind = match self.peek_kind() {
                TokenKind::KwInvariant => LoopContractKind::Invariant,
                TokenKind::KwDecreases => LoopContractKind::Decreases,
                _ => break,
            };
            let kw = self.advance();
            let expr_start = self.span_here();
            let expr = self.parse_no_struct_expr();
            let expr_span = expr_start.merge(self.prev_span());
            let span = kw.span.merge(self.ast.span(expr));
            out.push(LoopContract {
                kind,
                expr,
                expr_span,
                span,
                keyword_span: kw.span,
            });
        }
        out
    }

    fn parse_while(&mut self) -> NodeId {
        let start = self.span_here();
        self.advance(); // while
        let (let_pat, cond) = if self.eat(TokenKind::KwLet).is_some() {
            let pat = self.parse_pattern();
            self.expect(TokenKind::Eq);
            let cond = self.parse_no_struct_expr();
            (Some(pat), cond)
        } else {
            (None, self.parse_no_struct_expr())
        };
        let contracts = self.parse_loop_contracts();
        let body = self.parse_block();
        let span = start.merge(self.ast.span(body));
        self.ast.add(
            NodeKind::Expr(ExprKind::While { let_pat, cond, contracts, body }),
            span,
        )
    }

    fn parse_for(&mut self) -> NodeId {
        let start = self.span_here();
        self.advance(); // for
        let bstart = self.span_here();
        let by_ref = self.eat(TokenKind::Amp).is_some();
        let (first, first_wildcard) = self.parse_for_name();
        let first_ty = if self.eat(TokenKind::Colon).is_some() {
            Some(self.parse_type())
        } else {
            None
        };
        let mut second = None;
        let mut second_wildcard = false;
        let mut second_ty = None;
        if self.eat(TokenKind::Comma).is_some() {
            let (n, w) = self.parse_for_name();
            second = Some(n);
            second_wildcard = w;
            if self.eat(TokenKind::Colon).is_some() {
                second_ty = Some(self.parse_type());
            }
        }
        let bend = self.prev_span();
        let binding = ForBinding {
            by_ref,
            first,
            first_wildcard,
            first_ty,
            second,
            second_wildcard,
            second_ty,
            span: bstart.merge(bend),
        };
        self.expect(TokenKind::KwIn);
        let iter = self.parse_no_struct_expr();
        let range_end = if self.check(TokenKind::DotDot) || self.check(TokenKind::DotDotEq) {
            let inclusive = self.advance().kind == TokenKind::DotDotEq;
            let end = self.parse_no_struct_expr();
            Some((end, inclusive))
        } else {
            None
        };
        let contracts = self.parse_loop_contracts();
        let body = self.parse_block();
        let span = start.merge(self.ast.span(body));
        self.ast.add(
            NodeKind::Expr(ExprKind::For { binding, iter, range_end, contracts, body }),
            span,
        )
    }

    fn parse_for_name(&mut self) -> (Name, bool) {
        if let Some(t) = self.eat(TokenKind::Underscore) {
            (Name::new("_", t.span), true)
        } else {
            (self.expect_ident(), false)
        }
    }

    fn parse_control_expr(&mut self) -> NodeId {
        match self.peek_kind() {
            TokenKind::KwIf => self.parse_if(),
            TokenKind::KwMatch => self.parse_match(),
            TokenKind::KwWhile => self.parse_while(),
            TokenKind::KwFor => self.parse_for(),
            TokenKind::KwLoop => {
                let start = self.span_here();
                self.advance();
                let body = self.parse_block();
                let span = start.merge(self.ast.span(body));
                self.ast.add(NodeKind::Expr(ExprKind::Loop { body }), span)
            }
            TokenKind::KwBlock | TokenKind::LCurly => {
                if self.check(TokenKind::KwBlock) {
                    self.advance();
                }
                let body = self.parse_block();
                let span = self.ast.span(body);
                self.ast.add(NodeKind::Expr(ExprKind::Block(body)), span)
            }
            _ => self.parse_expr(),
        }
    }

    fn parse_struct_lit_body(&mut self) -> (Vec<NodeId>, bool, Span) {
        self.expect(TokenKind::LCurly);
        let mut fields = Vec::new();
        let mut rest = false;
        if self.eat(TokenKind::DotDot).is_some() {
            rest = true;
        } else {
            while !self.check(TokenKind::RCurly) && !self.check(TokenKind::Eof) {
                let fstart = self.span_here();
                let (name, value) = if self.check(TokenKind::Ident)
                    && self.peek_at(1) == TokenKind::Colon
                {
                    let n = self.expect_ident();
                    self.advance(); // colon
                    let v = self.parse_expr();
                    (Some(n), v)
                } else {
                    (None, self.parse_expr())
                };
                let fend = self.prev_span();
                fields.push(self.ast.add(
                    NodeKind::FieldInit(FieldInit {
                        name,
                        value,
                        span: fstart.merge(fend),
                    }),
                    fstart.merge(fend),
                ));
                if self.eat(TokenKind::Comma).is_none() {
                    break;
                }
                if self.eat(TokenKind::DotDot).is_some() {
                    rest = true;
                    break;
                }
                if self.check(TokenKind::RCurly) {
                    break;
                }
            }
        }
        self.expect(TokenKind::RCurly);
        (fields, rest, self.prev_span())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(src: &str) -> ParseResult {
        let mut sm = levy_diag::SourceMap::new();
        let id = sm.add_file("t.levy", src);
        let norm = &sm.file(id).unwrap().src;
        let lexed = levy_lexer::lex(id, norm);
        let mut r = parse(id, norm, &lexed.tokens);
        let mut diags = lexed.diagnostics;
        diags.append(&mut r.diagnostics);
        r.diagnostics = diags;
        r
    }

    #[test]
    fn parses_hello() {
        let r = parse_str(
            "import std::io;\nfn main() {\n    let lang = \"Levy\";\n    io::println(str(\"hello, \", lang));\n}\n",
        );
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
    }

    #[test]
    fn suppressed_struct_literal() {
        let r = parse_str("fn f() { if a { } }");
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
        let r2 = parse_str("fn f() { if (Foo { x: 1 }) { } }");
        assert!(r2.diagnostics.is_empty(), "{:?}", r2.diagnostics);
    }

    #[test]
    fn bail_contextual_to() {
        let r = parse_str("fn f() { bail Err(e) to outer; }");
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
        let r2 = parse_str("fn f() { bail to to recover; }");
        assert!(r2.diagnostics.is_empty(), "{:?}", r2.diagnostics);
    }

    #[test]
    fn tuple_float_split() {
        let r = parse_str("fn f() { let x = t.0.1; }");
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
    }

    #[test]
    fn non_assoc_cmp() {
        let r = parse_str("fn f() { let b = a < b < c; }");
        assert!(!r.diagnostics.is_empty());
    }

    #[test]
    fn no_panic_on_garbage() {
        let r = parse_str("fn main( { let = ; } @@ ]");
        assert!(!r.diagnostics.is_empty());
    }
}
