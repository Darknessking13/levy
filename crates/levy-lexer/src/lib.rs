//! Hand-written lexer for Levy (spec §1, grammar §6).

use levy_diag::{Diagnostic, SourceId, Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    // Identifiers and literals
    Ident,
    IntLit,
    FloatLit,
    CharLit,
    StrLit,
    RawStrLit,
    MultiStrLit,
    Underscore,

    // Keywords: declarations
    KwImport,
    KwPub,
    KwStruct,
    KwEnum,
    KwImpl,
    KwType,
    KwFn,
    KwLet,
    KwVar,
    KwConst,
    KwExtern,
    KwExport,
    KwThread,
    KwRecursive,
    KwPure,
    KwSpec,
    // Contracts & verification
    KwRequires,
    KwEnsures,
    KwEnsuresErr,
    KwInvariant,
    KwDecreases,
    KwAssert,
    KwForall,
    KwExists,
    // Types & primitives
    KwBool,
    KwI8,
    KwI16,
    KwI32,
    KwI64,
    KwIsize,
    KwU8,
    KwU16,
    KwU32,
    KwU64,
    KwUsize,
    KwF32,
    KwF64,
    KwCPtr,
    KwNever,
    // Control flow
    KwIf,
    KwElse,
    KwMatch,
    KwWhile,
    KwFor,
    KwIn,
    KwLoop,
    KwBlock,
    KwBreak,
    KwContinue,
    KwReturn,
    KwDefer,
    KwGuard,
    KwBail,
    // Literals & intrinsics
    KwTrue,
    KwFalse,
    KwNull,
    KwSelf,
    KwCopy,
    KwDefault,
    KwSizeof,
    KwSpawn,
    KwSpawnContained,
    KwAs,
    KwAsBang,

    // Operators and punctuation
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    PlusWrap,
    MinusWrap,
    StarWrap,
    Amp,
    Pipe,
    Caret,
    Bang,
    Tilde,
    Shl,
    Shr,
    AndAnd,
    OrOr,
    EqEq,
    BangEq,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,
    ShlEq,
    ShrEq,
    QQ,
    Question,
    Dot,
    DotDot,
    DotDotEq,
    ColonColon,
    Colon,
    Semi,
    Comma,
    Arrow,
    FatArrow,
    At,
    Hash,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LCurly,
    RCurly,

    Eof,
}

impl TokenKind {
    pub fn describe(self) -> &'static str {
        match self {
            TokenKind::Ident => "Ident",
            TokenKind::IntLit => "IntLit",
            TokenKind::FloatLit => "FloatLit",
            TokenKind::CharLit => "CharLit",
            TokenKind::StrLit => "StrLit",
            TokenKind::RawStrLit => "RawStrLit",
            TokenKind::MultiStrLit => "MultiStrLit",
            TokenKind::Underscore => "Underscore",
            TokenKind::KwImport => "import",
            TokenKind::KwPub => "pub",
            TokenKind::KwStruct => "struct",
            TokenKind::KwEnum => "enum",
            TokenKind::KwImpl => "impl",
            TokenKind::KwType => "type",
            TokenKind::KwFn => "fn",
            TokenKind::KwLet => "let",
            TokenKind::KwVar => "var",
            TokenKind::KwConst => "const",
            TokenKind::KwExtern => "extern",
            TokenKind::KwExport => "export",
            TokenKind::KwThread => "thread",
            TokenKind::KwRecursive => "recursive",
            TokenKind::KwPure => "pure",
            TokenKind::KwSpec => "spec",
            TokenKind::KwRequires => "requires",
            TokenKind::KwEnsures => "ensures",
            TokenKind::KwEnsuresErr => "ensures_err",
            TokenKind::KwInvariant => "invariant",
            TokenKind::KwDecreases => "decreases",
            TokenKind::KwAssert => "assert",
            TokenKind::KwForall => "forall",
            TokenKind::KwExists => "exists",
            TokenKind::KwBool => "bool",
            TokenKind::KwI8 => "i8",
            TokenKind::KwI16 => "i16",
            TokenKind::KwI32 => "i32",
            TokenKind::KwI64 => "i64",
            TokenKind::KwIsize => "isize",
            TokenKind::KwU8 => "u8",
            TokenKind::KwU16 => "u16",
            TokenKind::KwU32 => "u32",
            TokenKind::KwU64 => "u64",
            TokenKind::KwUsize => "usize",
            TokenKind::KwF32 => "f32",
            TokenKind::KwF64 => "f64",
            TokenKind::KwCPtr => "c_ptr",
            TokenKind::KwNever => "never",
            TokenKind::KwIf => "if",
            TokenKind::KwElse => "else",
            TokenKind::KwMatch => "match",
            TokenKind::KwWhile => "while",
            TokenKind::KwFor => "for",
            TokenKind::KwIn => "in",
            TokenKind::KwLoop => "loop",
            TokenKind::KwBlock => "block",
            TokenKind::KwBreak => "break",
            TokenKind::KwContinue => "continue",
            TokenKind::KwReturn => "return",
            TokenKind::KwDefer => "defer",
            TokenKind::KwGuard => "guard",
            TokenKind::KwBail => "bail",
            TokenKind::KwTrue => "true",
            TokenKind::KwFalse => "false",
            TokenKind::KwNull => "null",
            TokenKind::KwSelf => "self",
            TokenKind::KwCopy => "copy",
            TokenKind::KwDefault => "default",
            TokenKind::KwSizeof => "sizeof",
            TokenKind::KwSpawn => "spawn",
            TokenKind::KwSpawnContained => "spawn_contained",
            TokenKind::KwAs => "as",
            TokenKind::KwAsBang => "as!",
            TokenKind::Plus => "+",
            TokenKind::Minus => "-",
            TokenKind::Star => "*",
            TokenKind::Slash => "/",
            TokenKind::Percent => "%",
            TokenKind::PlusWrap => "+%",
            TokenKind::MinusWrap => "-%",
            TokenKind::StarWrap => "*%",
            TokenKind::Amp => "&",
            TokenKind::Pipe => "|",
            TokenKind::Caret => "^",
            TokenKind::Bang => "!",
            TokenKind::Tilde => "~",
            TokenKind::Shl => "<<",
            TokenKind::Shr => ">>",
            TokenKind::AndAnd => "&&",
            TokenKind::OrOr => "||",
            TokenKind::EqEq => "==",
            TokenKind::BangEq => "!=",
            TokenKind::Lt => "<",
            TokenKind::Le => "<=",
            TokenKind::Gt => ">",
            TokenKind::Ge => ">=",
            TokenKind::Eq => "=",
            TokenKind::PlusEq => "+=",
            TokenKind::MinusEq => "-=",
            TokenKind::StarEq => "*=",
            TokenKind::SlashEq => "/=",
            TokenKind::PercentEq => "%=",
            TokenKind::AmpEq => "&=",
            TokenKind::PipeEq => "|=",
            TokenKind::CaretEq => "^=",
            TokenKind::ShlEq => "<<=",
            TokenKind::ShrEq => ">>=",
            TokenKind::QQ => "??",
            TokenKind::Question => "?",
            TokenKind::Dot => ".",
            TokenKind::DotDot => "..",
            TokenKind::DotDotEq => "..=",
            TokenKind::ColonColon => "::",
            TokenKind::Colon => ":",
            TokenKind::Semi => ";",
            TokenKind::Comma => ",",
            TokenKind::Arrow => "->",
            TokenKind::FatArrow => "=>",
            TokenKind::At => "@",
            TokenKind::Hash => "#",
            TokenKind::LParen => "(",
            TokenKind::RParen => ")",
            TokenKind::LBracket => "[",
            TokenKind::RBracket => "]",
            TokenKind::LCurly => "{",
            TokenKind::RCurly => "}",
            TokenKind::Eof => "eof",
        }
    }

    pub fn keyword(text: &str) -> Option<TokenKind> {
        Some(match text {
            "import" => TokenKind::KwImport,
            "pub" => TokenKind::KwPub,
            "struct" => TokenKind::KwStruct,
            "enum" => TokenKind::KwEnum,
            "impl" => TokenKind::KwImpl,
            "type" => TokenKind::KwType,
            "fn" => TokenKind::KwFn,
            "let" => TokenKind::KwLet,
            "var" => TokenKind::KwVar,
            "const" => TokenKind::KwConst,
            "extern" => TokenKind::KwExtern,
            "export" => TokenKind::KwExport,
            "thread" => TokenKind::KwThread,
            "recursive" => TokenKind::KwRecursive,
            "pure" => TokenKind::KwPure,
            "spec" => TokenKind::KwSpec,
            "requires" => TokenKind::KwRequires,
            "ensures" => TokenKind::KwEnsures,
            "ensures_err" => TokenKind::KwEnsuresErr,
            "invariant" => TokenKind::KwInvariant,
            "decreases" => TokenKind::KwDecreases,
            "assert" => TokenKind::KwAssert,
            "forall" => TokenKind::KwForall,
            "exists" => TokenKind::KwExists,
            "bool" => TokenKind::KwBool,
            "i8" => TokenKind::KwI8,
            "i16" => TokenKind::KwI16,
            "i32" => TokenKind::KwI32,
            "i64" => TokenKind::KwI64,
            "isize" => TokenKind::KwIsize,
            "u8" => TokenKind::KwU8,
            "u16" => TokenKind::KwU16,
            "u32" => TokenKind::KwU32,
            "u64" => TokenKind::KwU64,
            "usize" => TokenKind::KwUsize,
            "f32" => TokenKind::KwF32,
            "f64" => TokenKind::KwF64,
            "c_ptr" => TokenKind::KwCPtr,
            "never" => TokenKind::KwNever,
            "if" => TokenKind::KwIf,
            "else" => TokenKind::KwElse,
            "match" => TokenKind::KwMatch,
            "while" => TokenKind::KwWhile,
            "for" => TokenKind::KwFor,
            "in" => TokenKind::KwIn,
            "loop" => TokenKind::KwLoop,
            "block" => TokenKind::KwBlock,
            "break" => TokenKind::KwBreak,
            "continue" => TokenKind::KwContinue,
            "return" => TokenKind::KwReturn,
            "defer" => TokenKind::KwDefer,
            "guard" => TokenKind::KwGuard,
            "bail" => TokenKind::KwBail,
            "true" => TokenKind::KwTrue,
            "false" => TokenKind::KwFalse,
            "null" => TokenKind::KwNull,
            "self" => TokenKind::KwSelf,
            "copy" => TokenKind::KwCopy,
            "default" => TokenKind::KwDefault,
            "sizeof" => TokenKind::KwSizeof,
            "spawn" => TokenKind::KwSpawn,
            "spawn_contained" => TokenKind::KwSpawnContained,
            "as" => TokenKind::KwAs,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct LexResult {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

pub struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    source: SourceId,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    pub fn new(source: SourceId, src: &'a str) -> Lexer<'a> {
        Lexer {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            source,
            tokens: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.source, start as u32, end as u32)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, off: usize) -> Option<u8> {
        self.bytes.get(self.pos + off).copied()
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        self.tokens.push(Token { kind, span: self.span(start, self.pos) });
    }

    fn error(&mut self, code: &str, msg: impl Into<String>, start: usize, end: usize) {
        self.diagnostics.push(Diagnostic::error(code, msg, self.span(start, end)));
    }

    pub fn lex(mut self) -> LexResult {
        loop {
            self.skip_trivia();
            let start = self.pos;
            let Some(b) = self.peek() else {
                self.tokens.push(Token {
                    kind: TokenKind::Eof,
                    span: self.span(start, start),
                });
                break;
            };
            // Raw string detection must precede identifier scanning.
            if b == b'r' && self.is_raw_string_start() {
                self.lex_raw_string(start);
                continue;
            }
            if b == b'"' {
                if self.peek_at(1) == Some(b'"') && self.peek_at(2) == Some(b'"') {
                    self.lex_multiline_string(start);
                } else {
                    self.lex_string(start);
                }
                continue;
            }
            if b == b'\'' {
                self.lex_char(start);
                continue;
            }
            if b.is_ascii_digit() {
                self.lex_number(start);
                continue;
            }
            if b.is_ascii_alphabetic() || b == b'_' {
                self.lex_ident_or_keyword(start);
                continue;
            }
            self.lex_punct(start);
        }
        LexResult { tokens: self.tokens, diagnostics: self.diagnostics }
    }

    fn skip_trivia(&mut self) {
        loop {
            match self.peek() {
                Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n') => {
                    self.pos += 1;
                }
                Some(b'/') if self.peek_at(1) == Some(b'/') => {
                    self.pos += 2;
                    while let Some(c) = self.peek() {
                        if c == b'\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                Some(b'/') if self.peek_at(1) == Some(b'*') => {
                    let start = self.pos;
                    self.pos += 2;
                    let mut depth = 1usize;
                    while depth > 0 {
                        match (self.peek(), self.peek_at(1)) {
                            (Some(b'/'), Some(b'*')) => {
                                depth += 1;
                                self.pos += 2;
                            }
                            (Some(b'*'), Some(b'/')) => {
                                depth -= 1;
                                self.pos += 2;
                            }
                            (Some(_), _) => self.pos += 1,
                            (None, _) => {
                                self.error(
                                    "L0001",
                                    "unterminated block comment",
                                    start,
                                    self.src.len(),
                                );
                                return;
                            }
                        }
                    }
                }
                _ => return,
            }
        }
    }

    fn is_raw_string_start(&self) -> bool {
        // r followed by zero or more '#' then '"'
        let mut off = 1;
        while self.peek_at(off) == Some(b'#') {
            off += 1;
        }
        self.peek_at(off) == Some(b'"')
    }

    fn lex_ident_or_keyword(&mut self, start: usize) {
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let text = &self.src[start..self.pos];
        if text == "as" && self.peek() == Some(b'!') {
            self.pos += 1;
            self.push(TokenKind::KwAsBang, start);
            return;
        }
        if text == "_" {
            self.push(TokenKind::Underscore, start);
            return;
        }
        let kind = TokenKind::keyword(text).unwrap_or(TokenKind::Ident);
        self.push(kind, start);
    }

    fn scan_digit_run(&mut self, radix: u32) -> bool {
        // Consume digits and underscores; return whether valid underscores.
        let mut valid = true;
        let mut prev_digit = false;
        let mut any = false;
        loop {
            match self.peek() {
                Some(c) if (c as char).is_digit(radix) => {
                    any = true;
                    prev_digit = true;
                    self.pos += 1;
                }
                Some(b'_') => {
                    if !prev_digit {
                        valid = false;
                    }
                    prev_digit = false;
                    self.pos += 1;
                }
                _ => break,
            }
        }
        if !prev_digit && any {
            valid = false; // trailing underscore
        }
        any && valid
    }

    fn lex_number(&mut self, start: usize) {
        let mut is_float = false;
        if self.peek() == Some(b'0') {
            match self.peek_at(1) {
                Some(b'x') | Some(b'b') | Some(b'o') => {
                    let spec = match self.peek_at(1) {
                        Some(b'x') => (16u32, 'x'),
                        Some(b'b') => (2u32, 'b'),
                        _ => (8u32, 'o'),
                    };
                    self.pos += 2;
                    let digit_start = self.pos;
                    let valid_underscores = self.scan_digit_run(spec.0);
                    // Consume stray alphanumeric characters to report a clean error.
                    let mut stray = false;
                    while let Some(c) = self.peek() {
                        if c.is_ascii_alphanumeric() || c == b'_' {
                            stray = true;
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    let digits_text = &self.src[digit_start..self.pos];
                    if digits_text.is_empty() {
                        self.error(
                            "L0002",
                            format!("expected digits after `0{}`", spec.1),
                            start,
                            self.pos,
                        );
                    } else if stray {
                        self.error(
                            "L0002",
                            format!("invalid digit in base-{} integer literal", spec.0),
                            start,
                            self.pos,
                        );
                    } else if !valid_underscores {
                        self.error(
                            "L0003",
                            "invalid underscore placement in integer literal",
                            start,
                            self.pos,
                        );
                    }
                    self.push(TokenKind::IntLit, start);
                    return;
                }
                _ => {}
            }
        }
        let dec_valid = self.scan_digit_run(10);
        if !dec_valid {
            self.error("L0003", "invalid underscore placement in integer literal", start, self.pos);
        }
        // Fraction: '.' only when immediately followed by a digit.
        if self.peek() == Some(b'.') && matches!(self.peek_at(1), Some(c) if c.is_ascii_digit()) {
            is_float = true;
            self.pos += 1;
            let frac_ok = self.scan_digit_run(10);
            if !frac_ok {
                self.error("L0003", "invalid underscore placement in float literal", start, self.pos);
            }
        }
        // Exponent
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            let save = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                is_float = true;
                let exp_ok = self.scan_digit_run(10);
                if !exp_ok {
                    self.error(
                        "L0003",
                        "invalid underscore placement in float exponent",
                        start,
                        self.pos,
                    );
                }
            } else {
                self.pos = save;
            }
        }
        // Reject a directly adjacent identifier suffix (no type suffixes in Levy).
        if matches!(self.peek(), Some(c) if c.is_ascii_alphabetic() || c == b'_') {
            while let Some(c) = self.peek() {
                if c.is_ascii_alphanumeric() || c == b'_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            self.error("L0004", "invalid suffix on numeric literal", start, self.pos);
        }
        self.push(if is_float { TokenKind::FloatLit } else { TokenKind::IntLit }, start);
    }

    fn scan_escape(&mut self, start: usize, token_span_start: usize) -> bool {
        // self.pos is at the backslash. Returns true if valid, advances past escape.
        let esc_start = self.pos;
        self.pos += 1;
        let Some(c) = self.peek() else {
            self.error("L0005", "unterminated escape sequence", token_span_start, self.pos);
            return false;
        };
        self.pos += 1;
        match c {
            b'n' | b'r' | b't' | b'0' | b'\\' | b'"' | b'\'' => true,
            b'x' => {
                let mut ok = true;
                for _ in 0..2 {
                    match self.peek() {
                        Some(h) if (h as char).is_ascii_hexdigit() => self.pos += 1,
                        _ => ok = false,
                    }
                }
                if !ok {
                    self.error(
                        "L0006",
                        "`\\x` escape requires exactly two hex digits",
                        esc_start,
                        self.pos,
                    );
                }
                ok
            }
            b'u' => {
                if self.peek() != Some(b'{') {
                    self.error("L0007", "`\\u` escape requires `{...}`", esc_start, self.pos);
                    return false;
                }
                self.pos += 1;
                let hex_start = self.pos;
                while let Some(h) = self.peek() {
                    if (h as char).is_ascii_hexdigit() {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                let digits = self.pos - hex_start;
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                } else {
                    self.error("L0007", "unterminated `\\u{...}` escape", esc_start, self.pos);
                    return false;
                }
                if digits == 0 || digits > 6 {
                    self.error(
                        "L0007",
                        "`\\u{...}` escape requires 1 to 6 hex digits",
                        esc_start,
                        self.pos,
                    );
                    return false;
                }
                let val = u32::from_str_radix(&self.src[hex_start..hex_start + digits], 16)
                    .unwrap_or(0x110000);
                if val > 0x10FFFF || (0xD800..=0xDFFF).contains(&val) {
                    self.error(
                        "L0008",
                        "`\\u{...}` escape is not a valid Unicode scalar value",
                        esc_start,
                        self.pos,
                    );
                    return false;
                }
                true
            }
            _ => {
                let _ = start;
                let escaped = self.src[esc_start + 1..].chars().next().unwrap();
                self.pos = esc_start + 1 + escaped.len_utf8();
                self.error(
                    "L0009",
                    format!("unknown escape sequence `\\{}`", escaped),
                    esc_start,
                    self.pos,
                );
                false
            }
        }
    }

    fn lex_string(&mut self, start: usize) {
        self.pos += 1; // opening quote
        loop {
            match self.peek() {
                None => {
                    self.error("L0010", "unterminated string literal", start, self.pos);
                    break;
                }
                Some(b'\n') => {
                    self.error(
                        "L0010",
                        "unescaped newline in string literal",
                        start,
                        self.pos,
                    );
                    break;
                }
                Some(b'"') => {
                    self.pos += 1;
                    break;
                }
                Some(b'\\') => {
                    self.scan_escape(start, start);
                }
                Some(_) => self.pos += 1,
            }
        }
        self.push(TokenKind::StrLit, start);
    }

    fn lex_raw_string(&mut self, start: usize) {
        self.pos += 1; // r
        let mut hashes = 0usize;
        while self.peek() == Some(b'#') {
            hashes += 1;
            self.pos += 1;
        }
        // opening quote
        self.pos += 1;
        loop {
            if self.pos >= self.bytes.len() {
                self.error("L0011", "unterminated raw string literal", start, self.pos);
                break;
            }
            if self.peek() == Some(b'"') {
                let mut ok = true;
                for k in 0..hashes {
                    if self.peek_at(1 + k) != Some(b'#') {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    self.pos += 1 + hashes;
                    break;
                }
            }
            self.pos += 1;
        }
        self.push(TokenKind::RawStrLit, start);
    }

    fn lex_multiline_string(&mut self, start: usize) {
        self.pos += 3; // """
        // Opening delimiter must end its line (allow horizontal whitespace only).
        let mut i = self.pos;
        while matches!(self.bytes.get(i), Some(b' ') | Some(b'\t')) {
            i += 1;
        }
        if self.bytes.get(i) == Some(&b'\r') {
            i += 1;
        }
        if self.bytes.get(i) != Some(&b'\n') {
            self.error(
                "L0012",
                "opening `\"\"\"` must be followed by a newline",
                start,
                i.min(self.src.len()),
            );
            // Continue scanning for closing delimiter to avoid cascades.
        } else {
            self.pos = i + 1;
        }
        // Find closing: a line whose optional horizontal whitespace is followed by """.
        let mut content_start = self.pos;
        let mut closing_line_ws: Option<(usize, usize)> = None; // (line_start, quote_pos)
        loop {
            if self.pos >= self.bytes.len() {
                self.error("L0013", "unterminated multiline string literal", start, self.pos);
                break;
            }
            // at start of a line
            let line_start = self.pos;
            let mut q = line_start;
            while matches!(self.bytes.get(q), Some(b' ') | Some(b'\t')) {
                q += 1;
            }
            if self.bytes.get(q) == Some(&b'"')
                && self.bytes.get(q + 1) == Some(&b'"')
                && self.bytes.get(q + 2) == Some(&b'"')
            {
                closing_line_ws = Some((line_start, q));
                self.pos = q + 3;
                break;
            }
            // advance to next line
            while let Some(c) = self.peek() {
                self.pos += 1;
                if c == b'\n' {
                    break;
                }
            }
        }
        if let Some((line_start, quote_pos)) = closing_line_ws {
            let ind = &self.src[line_start..quote_pos];
            if !validate_multiline(&self.src[content_start..line_start], ind) {
                self.error(
                    "L0014",
                    "multiline string line is not indented to the closing delimiter's indentation",
                    start,
                    self.pos,
                );
            }
        }
        let _ = &mut content_start;
        self.push(TokenKind::MultiStrLit, start);
    }

    fn lex_char(&mut self, start: usize) {
        self.pos += 1; // opening '
        match self.peek() {
            None | Some(b'\n') => {
                self.error("L0015", "unterminated character literal", start, self.pos);
                self.push(TokenKind::CharLit, start);
                return;
            }
            Some(b'\\') => {
                self.scan_escape(start, start);
            }
            Some(b'\'') => {
                self.error("L0016", "empty character literal", start, self.pos + 1);
            }
            Some(_) => {
                // one UTF-8 scalar value
                let ch = self.src[self.pos..].chars().next();
                if let Some(c) = ch {
                    self.pos += c.len_utf8();
                } else {
                    self.pos += 1;
                }
            }
        }
        if self.peek() == Some(b'\'') {
            self.pos += 1;
        } else {
            self.error("L0015", "unterminated character literal", start, self.pos);
            // consume until quote/newline for recovery
            while let Some(c) = self.peek() {
                if c == b'\'' || c == b'\n' {
                    if c == b'\'' {
                        self.pos += 1;
                    }
                    break;
                }
                self.pos += 1;
            }
        }
        self.push(TokenKind::CharLit, start);
    }

    fn lex_punct(&mut self, start: usize) {
        let rest = &self.src[self.pos..];
        let table: &[(&str, TokenKind)] = &[
            ("<<=", TokenKind::ShlEq),
            (">>=", TokenKind::ShrEq),
            ("..=", TokenKind::DotDotEq),
            ("+%", TokenKind::PlusWrap),
            ("-%", TokenKind::MinusWrap),
            ("*%", TokenKind::StarWrap),
            ("..", TokenKind::DotDot),
            ("::", TokenKind::ColonColon),
            ("->", TokenKind::Arrow),
            ("=>", TokenKind::FatArrow),
            ("??", TokenKind::QQ),
            ("&&", TokenKind::AndAnd),
            ("||", TokenKind::OrOr),
            ("==", TokenKind::EqEq),
            ("!=", TokenKind::BangEq),
            ("<=", TokenKind::Le),
            (">=", TokenKind::Ge),
            ("<<", TokenKind::Shl),
            (">>", TokenKind::Shr),
            ("+=", TokenKind::PlusEq),
            ("-=", TokenKind::MinusEq),
            ("*=", TokenKind::StarEq),
            ("/=", TokenKind::SlashEq),
            ("%=", TokenKind::PercentEq),
            ("&=", TokenKind::AmpEq),
            ("|=", TokenKind::PipeEq),
            ("^=", TokenKind::CaretEq),
        ];
        for (text, kind) in table {
            if rest.starts_with(text) {
                self.pos += text.len();
                self.push(*kind, start);
                return;
            }
        }
        let kind = match self.peek() {
            Some(b'+') => Some(TokenKind::Plus),
            Some(b'-') => Some(TokenKind::Minus),
            Some(b'*') => Some(TokenKind::Star),
            Some(b'/') => Some(TokenKind::Slash),
            Some(b'%') => Some(TokenKind::Percent),
            Some(b'&') => Some(TokenKind::Amp),
            Some(b'|') => Some(TokenKind::Pipe),
            Some(b'^') => Some(TokenKind::Caret),
            Some(b'!') => Some(TokenKind::Bang),
            Some(b'~') => Some(TokenKind::Tilde),
            Some(b'<') => Some(TokenKind::Lt),
            Some(b'>') => Some(TokenKind::Gt),
            Some(b'=') => Some(TokenKind::Eq),
            Some(b'?') => Some(TokenKind::Question),
            Some(b'.') => Some(TokenKind::Dot),
            Some(b':') => Some(TokenKind::Colon),
            Some(b';') => Some(TokenKind::Semi),
            Some(b',') => Some(TokenKind::Comma),
            Some(b'@') => Some(TokenKind::At),
            Some(b'#') => Some(TokenKind::Hash),
            Some(b'(') => Some(TokenKind::LParen),
            Some(b')') => Some(TokenKind::RParen),
            Some(b'[') => Some(TokenKind::LBracket),
            Some(b']') => Some(TokenKind::RBracket),
            Some(b'{') => Some(TokenKind::LCurly),
            Some(b'}') => Some(TokenKind::RCurly),
            _ => None,
        };
        if let Some(kind) = kind {
            self.pos += 1;
            self.push(kind, start);
        } else {
            // Skip the full UTF-8 character.
            let ch = self.src[self.pos..].chars().next();
            let len = ch.map(|c| c.len_utf8()).unwrap_or(1);
            let text = self.src[self.pos..self.pos + len].to_string();
            self.pos += len;
            self.error(
                "L0017",
                format!("unexpected character `{}`", text.escape_default()),
                start,
                self.pos,
            );
        }
    }
}

pub fn lex(source: SourceId, src: &str) -> LexResult {
    Lexer::new(source, src).lex()
}

fn validate_multiline(content: &str, ind: &str) -> bool {
    if content.is_empty() {
        return true;
    }
    for line in content.split('\n') {
        if line.starts_with(ind) {
            continue;
        }
        if line.trim_matches(|c| c == ' ' || c == '\t').is_empty()
            && line.len() < ind.len()
        {
            continue;
        }
        return false;
    }
    true
}

/// Split a multiline string token lexeme into its dedented content. `raw` is
/// the full source text including the `"""` delimiters.
pub fn decode_multiline(raw: &str) -> Vec<u8> {
    let Some(body) = raw.strip_prefix("\"\"\"") else { return Vec::new() };
    let Some(body) = body.strip_suffix("\"\"\"") else { return Vec::new() };
    // Strip the rest of the opening line.
    let body = if let Some(nl) = body.find('\n') {
        &body[nl + 1..]
    } else {
        return Vec::new();
    };
    // Find closing line: last line of `body` (ends right before closing """).
    let (content, ind) = match body.rfind('\n') {
        Some(pos) => (&body[..pos], &body[pos + 1..]),
        None => ("", body),
    };
    let ind = ind.trim_end_matches(|c| c == '\r');
    // Only spaces/tabs are valid indentation; anything else means no closing line.
    if !ind.chars().all(|c| c == ' ' || c == '\t') {
        return Vec::new();
    }
    let mut out = String::new();
    let lines: Vec<&str> = content.split('\n').collect();
    for (i, line) in lines.iter().enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let stripped = if let Some(s) = line.strip_prefix(ind) {
            s.to_string()
        } else if line.trim_matches(|c| c == ' ' || c == '\t').is_empty() {
            String::new()
        } else {
            line.to_string()
        };
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&stripped);
    }
    out.into_bytes()
}

/// Decode an integer literal (underscores removed). Returns an error message
/// on overflow past `u64`.
pub fn parse_int_literal(text: &str) -> Result<u64, String> {
    let clean: String = text.chars().filter(|&c| c != '_').collect();
    let (digits, radix) = if let Some(s) = clean.strip_prefix("0x") {
        (s, 16)
    } else if let Some(s) = clean.strip_prefix("0b") {
        (s, 2)
    } else if let Some(s) = clean.strip_prefix("0o") {
        (s, 8)
    } else {
        (clean.as_str(), 10)
    };
    if digits.is_empty() {
        return Err("empty integer literal".to_string());
    }
    u64::from_str_radix(digits, radix)
        .map_err(|_| format!("integer literal `{}` does not fit in u64", text))
}

pub fn parse_float_literal(text: &str) -> Result<f64, String> {
    let clean: String = text.chars().filter(|&c| c != '_').collect();
    clean
        .parse::<f64>()
        .map_err(|_| format!("invalid float literal `{}`", text))
}

/// Decode one character escape starting at the backslash; returns (scalar, bytes consumed).
fn decode_escape(chars: &mut std::iter::Peekable<std::str::Chars>) -> Result<u32, String> {
    // caller consumed '\\'
    let Some(c) = chars.next() else { return Err("unterminated escape".into()) };
    Ok(match c {
        'n' => '\n' as u32,
        'r' => '\r' as u32,
        't' => '\t' as u32,
        '0' => 0,
        '\\' => '\\' as u32,
        '"' => '"' as u32,
        '\'' => '\'' as u32,
        'x' => {
            let mut v = 0u32;
            for _ in 0..2 {
                let Some(h) = chars.next() else { return Err("incomplete \\x escape".into()) };
                let Some(d) = h.to_digit(16) else { return Err("bad \\x escape".into()) };
                v = v * 16 + d;
            }
            v
        }
        'u' => {
            if chars.next() != Some('{') {
                return Err("bad \\u escape".into());
            }
            let mut v = 0u32;
            let mut n = 0;
            loop {
                match chars.next() {
                    Some('}') => break,
                    Some(h) => {
                        let Some(d) = h.to_digit(16) else { return Err("bad \\u escape".into()) };
                        v = v.saturating_mul(16).saturating_add(d);
                        n += 1;
                    }
                    None => return Err("unterminated \\u escape".into()),
                }
            }
            if n == 0 || n > 6 || v > 0x10FFFF || (0xD800..=0xDFFF).contains(&v) {
                return Err("invalid \\u scalar".into());
            }
            v
        }
        other => return Err(format!("unknown escape \\{}", other)),
    })
}

pub fn decode_string_literal(raw: &str) -> Result<Vec<u8>, String> {
    let inner = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or_else(|| "malformed string literal".to_string())?;
    let mut out: Vec<u8> = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let v = decode_escape(&mut chars)?;
            if v <= 0xFF && !raw_escape_is_unicode(inner, v) {
                // Both \xNN and \u{NN} with value <= 0xFF encode the scalar in UTF-8
                // per spec; only \xNN is a raw byte. Distinguish by re-checking the
                // escape kind would be fragile here, so encode as UTF-8 scalar
                // (matches ASCII and controls; \xNN > 0x7F differs, handled below).
                let ch = char::from_u32(v).unwrap_or('\u{FFFD}');
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            } else {
                let ch = char::from_u32(v).unwrap_or('\u{FFFD}');
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
        } else {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    Ok(out)
}

fn raw_escape_is_unicode(_inner: &str, _v: u32) -> bool {
    false
}

/// More precise decoder that keeps `\xNN` as a raw byte (spec §1.3).
pub fn decode_string_bytes(raw: &str) -> Result<Vec<u8>, String> {
    let inner = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or_else(|| "malformed string literal".to_string())?;
    let mut out: Vec<u8> = Vec::new();
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i >= bytes.len() {
                return Err("unterminated escape".into());
            }
            match bytes[i] {
                b'x' => {
                    if i + 2 >= bytes.len() {
                        return Err("incomplete \\x escape".into());
                    }
                    let h = inner.get(i + 1..i + 3).ok_or("bad \\x escape")?;
                    let v = u32::from_str_radix(h, 16).map_err(|_| "bad \\x escape".to_string())?;
                    out.push(v as u8);
                    i += 3;
                }
                b'u' => {
                    let rest = &inner[i..];
                    let Some(open) = rest.find('{') else { return Err("bad \\u escape".into()) };
                    let Some(close) = rest.find('}') else { return Err("bad \\u escape".into()) };
                    if open != 1 {
                        return Err("bad \\u escape".into());
                    }
                    let hex = &rest[2..close];
                    let v = u32::from_str_radix(hex, 16).map_err(|_| "bad \\u escape".to_string())?;
                    let ch = char::from_u32(v).ok_or_else(|| "bad \\u scalar".to_string())?;
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    i += close + 1;
                }
                c => {
                    let esc = match c {
                        b'n' => b'\n',
                        b'r' => b'\r',
                        b't' => b'\t',
                        b'0' => 0,
                        b'\\' => b'\\',
                        b'"' => b'"',
                        b'\'' => b'\'',
                        _ => return Err(format!("unknown escape \\{}", c as char)),
                    };
                    out.push(esc);
                    i += 1;
                }
            }
        } else {
            // Copy one UTF-8 char.
            let ch = inner[i..].chars().next().ok_or_else(|| "bad utf8".to_string())?;
            let mut buf = [0u8; 4];
            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            i += ch.len_utf8();
        }
    }
    Ok(out)
}

pub fn decode_char_literal(raw: &str) -> Result<u32, String> {
    let inner = raw
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .ok_or_else(|| "malformed char literal".to_string())?;
    let mut chars = inner.chars().peekable();
    let Some(c) = chars.next() else { return Err("empty char literal".into()) };
    if c == '\\' {
        let v = decode_escape(&mut chars)?;
        if chars.peek().is_some() {
            return Err("multiple characters in char literal".into());
        }
        Ok(v)
    } else {
        if chars.peek().is_some() {
            return Err("multiple characters in char literal".into());
        }
        Ok(c as u32)
    }
}

pub fn decode_raw_literal(raw: &str) -> Vec<u8> {
    let bytes = raw.as_bytes();
    let mut i = 1usize; // skip r
    let mut hashes = 0;
    while i < bytes.len() && bytes[i] == b'#' {
        hashes += 1;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'"' {
        i += 1;
    }
    let end = bytes.len().saturating_sub(1 + hashes);
    if i <= end {
        bytes[i..end].to_vec()
    } else {
        Vec::new()
    }
}

/// Decode a literal token's source text.
pub fn decode_token_literal(kind: TokenKind, raw: &str) -> Vec<u8> {
    match kind {
        TokenKind::StrLit => decode_string_bytes(raw).unwrap_or_default(),
        TokenKind::RawStrLit => decode_raw_literal(raw),
        TokenKind::MultiStrLit => decode_multiline(raw),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        let mut sm = levy_diag::SourceMap::new();
        let id = sm.add_file("t.levy", src);
        lex(id, &sm.file(id).unwrap().src).tokens.into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn range_not_float() {
        assert_eq!(
            kinds("0..10"),
            vec![TokenKind::IntLit, TokenKind::DotDot, TokenKind::IntLit, TokenKind::Eof]
        );
        assert_eq!(kinds("0.1"), vec![TokenKind::FloatLit, TokenKind::Eof]);
        assert_eq!(
            kinds("1_000.5e-2"),
            vec![TokenKind::FloatLit, TokenKind::Eof]
        );
    }

    #[test]
    fn keywords_and_ops() {
        let k = kinds("as! +% ..= ?? :: -> =>");
        assert_eq!(
            k,
            vec![
                TokenKind::KwAsBang,
                TokenKind::PlusWrap,
                TokenKind::DotDotEq,
                TokenKind::QQ,
                TokenKind::ColonColon,
                TokenKind::Arrow,
                TokenKind::FatArrow,
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn nested_comments() {
        let k = kinds("1 /* a /* b */ c */ 2");
        assert_eq!(k, vec![TokenKind::IntLit, TokenKind::IntLit, TokenKind::Eof]);
    }

    #[test]
    fn raw_strings() {
        assert_eq!(kinds(r##"r#"a " b"#"##), vec![TokenKind::RawStrLit, TokenKind::Eof]);
        assert_eq!(decode_raw_literal(r##"r#"a " b"#"##), b"a \" b".to_vec());
        assert_eq!(kinds(r#"r"x""#), vec![TokenKind::RawStrLit, TokenKind::Eof]);
    }

    #[test]
    fn escapes_decode() {
        assert_eq!(decode_string_bytes(r#""a\n\x41\u{42}""#).unwrap(), b"a\nAB".to_vec());
        assert_eq!(decode_char_literal(r"'\u{1F600}'").unwrap(), 0x1F600);
        assert_eq!(decode_string_bytes(r#""\x00""#).unwrap(), vec![0]);
    }

    #[test]
    fn multiline_dedent() {
        let src = "\"\"\"\n  hi\n    there\n  \"\"\"";
        assert_eq!(decode_multiline(src), b"hi\n  there".to_vec());
    }

    #[test]
    fn underscore_errors() {
        let mut sm = levy_diag::SourceMap::new();
        for bad in ["1__0", "1_", "0x_1"] {
            let id = sm.add_file("t.levy", bad);
            let r = lex(id, &sm.file(id).unwrap().src);
            assert!(!r.diagnostics.is_empty(), "expected error for {bad}");
        }
    }
}
