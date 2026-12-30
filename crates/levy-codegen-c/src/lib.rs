//! Portable C11 code generation for the M5 subset of Levy.
//!
//! The generated translation unit includes `levy_rt.h` and `levy_contract.h`,
//! uses `levy_`-prefixed identifiers, emits `#line` directives mapped to Levy
//! source spans, and keeps all signed arithmetic free of C undefined behavior:
//! debug builds check overflow, release builds wrap through unsigned types,
//! Euclidean `%` and division-by-zero checks are implemented explicitly.

use levy_ast::{AssignOp, BinOp, UnaryOp};
use levy_diag::{Diagnostic, SourceMap, Span};
use levy_ir::{dump_ir, IrBlock, IrExpr, IrExprKind, IrFunction, IrProgram, IrStmt, IrType};
use levy_sema::types::BuiltinKind;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractMode {
    Off,
    Requires,
    Full,
}

impl ContractMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ContractMode::Off => "off",
            ContractMode::Requires => "requires",
            ContractMode::Full => "full",
        }
    }
    pub fn c_macro(self) -> &'static str {
        match self {
            ContractMode::Off => "LEVY_CONTRACT_MODE_OFF",
            ContractMode::Requires => "LEVY_CONTRACT_MODE_REQUIRES",
            ContractMode::Full => "LEVY_CONTRACT_MODE_FULL",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CodegenOptions {
    pub release: bool,
    pub contract_mode: ContractMode,
}

pub fn generate(
    prog: &IrProgram,
    sm: &SourceMap,
    opts: CodegenOptions,
) -> Result<String, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    if prog.entry().is_none() {
        diags.push(Diagnostic::error(
            "E1001",
            "program has no `fn main()` entry point",
            Span::dummy(),
        ));
        return Err(diags);
    }
    let mut gen = Gen {
        prog,
        sm,
        opts,
        out: String::new(),
        tmp: 0,
        local_map: HashMap::new(),
        funcs: HashMap::new(),
        diags,
    };
    gen.run();
    if !gen.diags.is_empty() {
        return Err(gen.diags);
    }
    Ok(gen.out)
}

struct Gen<'a> {
    prog: &'a IrProgram,
    sm: &'a SourceMap,
    opts: CodegenOptions,
    out: String,
    tmp: u32,
    local_map: HashMap<u32, levy_ir::IrLocal>,
    funcs: HashMap<u32, String>,
    diags: Vec<Diagnostic>,
}

fn c_type(t: IrType) -> &'static str {
    match t {
        IrType::Unit | IrType::Never => "void",
        IrType::Bool => "bool",
        IrType::I8 => "int8_t",
        IrType::I16 => "int16_t",
        IrType::I32 => "int32_t",
        IrType::I64 => "int64_t",
        IrType::Isize => "intptr_t",
        IrType::U8 => "uint8_t",
        IrType::U16 => "uint16_t",
        IrType::U32 => "uint32_t",
        IrType::U64 => "uint64_t",
        IrType::Usize => "uintptr_t",
        IrType::F32 => "float",
        IrType::F64 => "double",
        IrType::CPtr => "void *",
        IrType::SliceU8 => "levy_slice",
    }
}

fn type_suffix(t: IrType) -> &'static str {
    match t {
        IrType::I8 => "i8",
        IrType::I16 => "i16",
        IrType::I32 => "i32",
        IrType::I64 => "i64",
        IrType::Isize => "isize",
        IrType::U8 => "u8",
        IrType::U16 => "u16",
        IrType::U32 => "u32",
        IrType::U64 => "u64",
        IrType::Usize => "usize",
        IrType::F32 => "f32",
        IrType::F64 => "f64",
        IrType::Bool => "bool",
        IrType::Unit => "unit",
        IrType::CPtr => "cptr",
        IrType::SliceU8 => "slice",
        IrType::Never => "never",
    }
}

fn unsigned_type(t: IrType) -> &'static str {
    match t {
        IrType::I8 => "uint8_t",
        IrType::I16 => "uint16_t",
        IrType::I32 => "uint32_t",
        IrType::I64 => "uint64_t",
        IrType::Isize => "uintptr_t",
        IrType::U8 => "uint8_t",
        IrType::U16 => "uint16_t",
        IrType::U32 => "uint32_t",
        IrType::U64 => "uint64_t",
        IrType::Usize => "uintptr_t",
        _ => "uint64_t",
    }
}

fn bits_of(t: IrType) -> u32 {
    match t {
        IrType::I8 | IrType::U8 => 8,
        IrType::I16 | IrType::U16 => 16,
        IrType::I32 | IrType::U32 => 32,
        _ => 64,
    }
}

fn int_limits(t: IrType) -> (&'static str, &'static str) {
    match t {
        IrType::I8 => ("INT8_MIN", "INT8_MAX"),
        IrType::I16 => ("INT16_MIN", "INT16_MAX"),
        IrType::I32 => ("INT32_MIN", "INT32_MAX"),
        IrType::I64 => ("INT64_MIN", "INT64_MAX"),
        IrType::Isize => ("INTPTR_MIN", "INTPTR_MAX"),
        _ => ("0", "UINT64_MAX"),
    }
}

impl<'a> Gen<'a> {
    fn run(&mut self) {
        for loc in &self.prog.locals {
            self.local_map.insert(loc.id, loc.clone());
        }
        for f in &self.prog.functions {
            self.funcs.insert(f.def_id, f.c_name.clone());
        }
        self.emit_preamble();
        for f in &self.prog.functions {
            self.emit_prototype(f);
        }
        self.out.push('\n');
        for f in &self.prog.functions {
            self.emit_function(f);
        }
        self.emit_main_wrapper();
    }

    fn emit_preamble(&mut self) {
        let mut s = String::new();
        s.push_str("/* Generated by levyc (M5 C11 backend). Do not edit by hand. */\n");
        s.push_str(&format!(
            "#define LEVY_CONTRACT_MODE {}\n",
            self.opts.contract_mode.c_macro()
        ));
        s.push_str("#include \"levy_rt.h\"\n");
        s.push_str("#include \"levy_contract.h\"\n");
        s.push_str("#include <stdio.h>\n");
        s.push_str("#include <stdlib.h>\n");
        s.push_str("#include <string.h>\n");
        s.push_str("#include <stdint.h>\n");
        s.push_str("#include <stdbool.h>\n");
        s.push_str("#include <limits.h>\n");
        s.push_str("#include <inttypes.h>\n#include <math.h>\n\n");
        if self.opts.release {
            s.push_str("/* release build: wrapping arithmetic, no debug overflow checks */\n");
            s.push_str("#ifdef LEVY_DEBUG\n#undef LEVY_DEBUG\n#endif\n");
            s.push_str("#define LEVY_CHECKS 0\n\n");
        } else {
            s.push_str("#define LEVY_DEBUG 1\n");
            s.push_str("#define LEVY_CHECKS 1\n\n");
        }
        s.push_str(&format!(
            "const uint32_t levy_contract_mode = {};\n",
            self.opts.contract_mode.c_macro()
        ));
        s.push_str(&format!(
            "const char levy_contract_mode_tag[] = \"levy:contracts={}\";\n",
            self.opts.contract_mode.as_str()
        ));
        s.push_str("const LevyContract levy_contracts[1] = { {\"\", \"\", \"\", 0, LEVY_CONTRACT_REQUIRES} };\n");
        s.push_str("const size_t levy_contracts_len = 0;\n\n");
        s.push_str(&self.common_helpers());
        s.push_str(&self.arith_helpers());
        s.push_str(&self.cast_helpers());
        // String literals.
        for (i, bytes) in self.prog.strings.iter().enumerate() {
            s.push_str(&format!("static const unsigned char levy_str_{}[] = {{", i));
            for b in bytes {
                s.push_str(&format!("0x{:02x},", b));
            }
            s.push_str("0x00};\n");
        }
        s.push_str("\n");
        self.out.push_str(&s);
    }

    fn common_helpers(&self) -> String {
        let mut s = String::new();
        s.push_str(
            r#"static const unsigned char levy_msg_overflow[] = "signed integer overflow";
static const unsigned char levy_msg_divzero[] = "division by zero";
static const unsigned char levy_msg_abort[] = "aborted";

static inline void levy_overflow_abort(const char *file, int line) {
    levy_slice m;
    m.data = (void *)levy_msg_overflow;
    m.len = (int64_t)(sizeof(levy_msg_overflow) - 1);
    levy_runtime_abort(m, file, line);
}

static inline void levy_divzero_abort(const char *file, int line) {
    levy_slice m;
    m.data = (void *)levy_msg_divzero;
    m.len = (int64_t)(sizeof(levy_msg_divzero) - 1);
    levy_runtime_abort(m, file, line);
}

static inline void levy_plain_abort(const char *file, int line) {
    levy_slice m;
    m.data = (void *)levy_msg_abort;
    m.len = (int64_t)(sizeof(levy_msg_abort) - 1);
    levy_runtime_abort(m, file, line);
}

static inline void levy_emit_bytes(levy_slice s, FILE *f) {
    if (s.data != NULL && s.len > 0) {
        size_t n = fwrite(s.data, 1, (size_t)s.len, f);
        (void)n;
    }
}

static inline void levy_emit_nl(FILE *f) {
    int c = fputc('\n', f);
    (void)c;
}

static inline void levy_emit_str(const char *s, FILE *f) {
    if (s != NULL) {
        size_t n = fwrite(s, 1, strlen(s), f);
        (void)n;
    }
}

static inline bool levy_slice_eq(levy_slice a, levy_slice b) {
    if (a.len != b.len) return false;
    if (a.len <= 0) return true;
    if (a.data == NULL || b.data == NULL) return false;
    return memcmp(a.data, b.data, (size_t)a.len) == 0;
}

static inline int levy_buf_append_slice(char *dst, size_t cap, int pos, levy_slice s) {
    if (pos < 0) pos = 0;
    if ((size_t)pos >= cap) return pos;
    size_t avail = cap - (size_t)pos - 1u;
    size_t n = s.len > 0 ? (size_t)s.len : 0u;
    if (n > avail) n = avail;
    if (n > 0 && s.data != NULL) memcpy(dst + pos, s.data, n);
    pos += (int)n;
    dst[pos] = '\0';
    return pos;
}

static inline int levy_buf_append_i64(char *dst, size_t cap, int pos, int64_t v) {
    if ((size_t)pos >= cap) return pos;
    int n = snprintf(dst + pos, cap - (size_t)pos, "%" PRId64, v);
    if (n < 0) return pos;
    if ((size_t)n >= cap - (size_t)pos) return (int)(cap - 1u);
    return pos + n;
}

static inline int levy_buf_append_u64(char *dst, size_t cap, int pos, uint64_t v) {
    if ((size_t)pos >= cap) return pos;
    int n = snprintf(dst + pos, cap - (size_t)pos, "%" PRIu64, v);
    if (n < 0) return pos;
    if ((size_t)n >= cap - (size_t)pos) return (int)(cap - 1u);
    return pos + n;
}

static inline int levy_buf_append_f64(char *dst, size_t cap, int pos, double v) {
    if ((size_t)pos >= cap) return pos;
    int n = snprintf(dst + pos, cap - (size_t)pos, "%.17g", v);
    if (n < 0) return pos;
    if ((size_t)n >= cap - (size_t)pos) return (int)(cap - 1u);
    return pos + n;
}

static inline int levy_buf_append_f32(char *dst, size_t cap, int pos, float v) {
    if ((size_t)pos >= cap) return pos;
    int n = snprintf(dst + pos, cap - (size_t)pos, "%.9g", (double)v);
    if (n < 0) return pos;
    if ((size_t)n >= cap - (size_t)pos) return (int)(cap - 1u);
    return pos + n;
}

static inline double levy_fmod_euclid(double a, double b, const char *file, int line) {
    if (b == 0.0) levy_divzero_abort(file, line);
    double r = fmod(a, b);
    if (r < 0.0) r += fabs(b);
    return r;
}

static inline int levy_buf_append_char(char *dst, size_t cap, int pos, uint32_t c) {
    unsigned char tmp[4];
    size_t n = 0;
    if (c <= 0x7Fu) {
        tmp[0] = (unsigned char)c; n = 1;
    } else if (c <= 0x7FFu) {
        tmp[0] = (unsigned char)(0xC0u | (c >> 6));
        tmp[1] = (unsigned char)(0x80u | (c & 0x3Fu)); n = 2;
    } else if (c <= 0xFFFFu) {
        tmp[0] = (unsigned char)(0xE0u | (c >> 12));
        tmp[1] = (unsigned char)(0x80u | ((c >> 6) & 0x3Fu));
        tmp[2] = (unsigned char)(0x80u | (c & 0x3Fu)); n = 3;
    } else {
        tmp[0] = (unsigned char)(0xF0u | (c >> 18));
        tmp[1] = (unsigned char)(0x80u | ((c >> 12) & 0x3Fu));
        tmp[2] = (unsigned char)(0x80u | ((c >> 6) & 0x3Fu));
        tmp[3] = (unsigned char)(0x80u | (c & 0x3Fu)); n = 4;
    }
    levy_slice sl;
    sl.data = (void *)tmp;
    sl.len = (int64_t)n;
    return levy_buf_append_slice(dst, cap, pos, sl);
}

static inline int levy_buf_append_bool(char *dst, size_t cap, int pos, bool v) {
    levy_slice s;
    s.data = (void *)(v ? "true" : "false");
    s.len = v ? 4 : 5;
    return levy_buf_append_slice(dst, cap, pos, s);
}

"#,
        );
        s
    }

    fn arith_helpers(&self) -> String {
        let mut s = String::new();
        let signed = [
            (IrType::I8, "i8", "int8_t", "uint8_t", "INT8_MIN", "INT8_MAX", 8u32),
            (IrType::I16, "i16", "int16_t", "uint16_t", "INT16_MIN", "INT16_MAX", 16),
            (IrType::I32, "i32", "int32_t", "uint32_t", "INT32_MIN", "INT32_MAX", 32),
            (IrType::I64, "i64", "int64_t", "uint64_t", "INT64_MIN", "INT64_MAX", 64),
            (IrType::Isize, "isize", "intptr_t", "uintptr_t", "INTPTR_MIN", "INTPTR_MAX", 64),
        ];
        for (_, suf, ty, uty, mn, mx, bits) in signed.iter().copied() {
            let prod_u = if bits <= 16 {
                format!("(uint32_t)((uint32_t)ua * (uint32_t)ub)")
            } else if bits == 32 {
                format!("(uint32_t)((uint64_t)ua * (uint64_t)ub)")
            } else {
                "ua * ub".to_string()
            };
            let add_wrap = format!(
                "static inline {ty} levy_wrap_add_{suf}({ty} a, {ty} b) {{\n  {uty} ua = ({uty})a, ub = ({uty})b;\n  {uty} ur = ({uty})(ua + ub);\n  {ty} r; memcpy(&r, &ur, sizeof r); return r;\n}}\n"
            );
            let sub_wrap = format!(
                "static inline {ty} levy_wrap_sub_{suf}({ty} a, {ty} b) {{\n  {uty} ua = ({uty})a, ub = ({uty})b;\n  {uty} ur = ({uty})(ua - ub);\n  {ty} r; memcpy(&r, &ur, sizeof r); return r;\n}}\n"
            );
            let mul_wrap = format!(
                "static inline {ty} levy_wrap_mul_{suf}({ty} a, {ty} b) {{\n  {uty} ua = ({uty})a, ub = ({uty})b;\n  {uty} ur = ({uty})({prod_u});\n  {ty} r; memcpy(&r, &ur, sizeof r); return r;\n}}\n"
            );
            let neg_wrap = format!(
                "static inline {ty} levy_wrap_neg_{suf}({ty} a) {{\n  {uty} ua = ({uty})a;\n  {uty} ur = ({uty})(0u - ua);\n  {ty} r; memcpy(&r, &ur, sizeof r); return r;\n}}\n"
            );
            s.push_str(&add_wrap);
            s.push_str(&sub_wrap);
            s.push_str(&mul_wrap);
            s.push_str(&neg_wrap);
            let add = format!(
                r#"static inline {ty} levy_add_{suf}({ty} a, {ty} b, const char *file, int line) {{
#ifdef LEVY_DEBUG
  if ((b > 0 && a > ({mx} - b)) || (b < 0 && a < ({mn} - b))) levy_overflow_abort(file, line);
  return ({ty})(a + b);
#else
  (void)file; (void)line;
  return levy_wrap_add_{suf}(a, b);
#endif
}}
"#,
                ty = ty,
                suf = suf,
                mx = mx,
                mn = mn
            );
            let sub = format!(
                r#"static inline {ty} levy_sub_{suf}({ty} a, {ty} b, const char *file, int line) {{
#ifdef LEVY_DEBUG
  if ((b < 0 && a > ({mx} + b)) || (b > 0 && a < ({mn} + b))) levy_overflow_abort(file, line);
  return ({ty})(a - b);
#else
  (void)file; (void)line;
  return levy_wrap_sub_{suf}(a, b);
#endif
}}
"#,
                ty = ty,
                suf = suf,
                mx = mx,
                mn = mn
            );
            let mul = format!(
                r#"static inline {ty} levy_mul_{suf}({ty} a, {ty} b, const char *file, int line) {{
#ifdef LEVY_DEBUG
  if (a == 0 || b == 0) return ({ty})0;
  if (a > 0) {{
    if (b > 0) {{ if (a > ({mx} / b)) levy_overflow_abort(file, line); }}
    else {{ if (b < ({mn} / a)) levy_overflow_abort(file, line); }}
  }} else {{
    if (b > 0) {{ if (a < ({mn} / b)) levy_overflow_abort(file, line); }}
    else {{ if (b < ({mx} / a)) levy_overflow_abort(file, line); }}
  }}
  return ({ty})(a * b);
#else
  (void)file; (void)line;
  return levy_wrap_mul_{suf}(a, b);
#endif
}}
"#,
                ty = ty,
                suf = suf,
                mx = mx,
                mn = mn
            );
            let neg = format!(
                r#"static inline {ty} levy_neg_{suf}({ty} a, const char *file, int line) {{
#ifdef LEVY_DEBUG
  if (a == {mn}) levy_overflow_abort(file, line);
  return ({ty})(-a);
#else
  (void)file; (void)line;
  return levy_wrap_neg_{suf}(a);
#endif
}}
"#,
                ty = ty,
                suf = suf,
                mn = mn
            );
            let div = format!(
                r#"static inline {ty} levy_div_{suf}({ty} a, {ty} b, const char *file, int line) {{
  if (b == 0) levy_divzero_abort(file, line);
  if (a == {mn} && b == ({ty})-1) {{
#ifdef LEVY_DEBUG
    levy_overflow_abort(file, line);
    return ({ty})0;
#else
    return {mn};
#endif
  }}
  return ({ty})(a / b);
}}
"#,
                ty = ty,
                suf = suf,
                mn = mn
            );
            let rem = format!(
                r#"static inline {ty} levy_mod_{suf}({ty} a, {ty} b, const char *file, int line) {{
  if (b == 0) levy_divzero_abort(file, line);
  if (a == {mn} && b == ({ty})-1) {{
#ifdef LEVY_DEBUG
    levy_overflow_abort(file, line);
#endif
    return ({ty})0;
  }}
  {ty} r = ({ty})(a % b);
  {uty} ur = ({uty})r;
  {uty} ub = (b > 0) ? ({uty})b : ({uty})(0u - ({uty})b);
  if (r < 0) ur = ({uty})(ur + ub);
  {ty} out; memcpy(&out, &ur, sizeof out); return out;
}}
"#,
                ty = ty,
                suf = suf,
                mn = mn,
                uty = uty
            );
            s.push_str(&add);
            s.push_str(&sub);
            s.push_str(&mul);
            s.push_str(&neg);
            s.push_str(&div);
            s.push_str(&rem);
        }
        let unsigned = [
            (IrType::U8, "u8", "uint8_t", 8u32),
            (IrType::U16, "u16", "uint16_t", 16),
            (IrType::U32, "u32", "uint32_t", 32),
            (IrType::U64, "u64", "uint64_t", 64),
            (IrType::Usize, "usize", "uintptr_t", 64),
        ];
        for (_, suf, ty, bits) in unsigned.iter().copied() {
            let prod = if bits <= 16 {
                format!("({ty})((uint32_t)a * (uint32_t)b)")
            } else if bits == 32 {
                format!("({ty})((uint64_t)a * (uint64_t)b)")
            } else {
                format!("({ty})(a * b)")
            };
            s.push_str(&format!(
                "static inline {ty} levy_add_{suf}({ty} a, {ty} b) {{ return ({ty})(a + b); }}\n"
            ));
            s.push_str(&format!(
                "static inline {ty} levy_sub_{suf}({ty} a, {ty} b) {{ return ({ty})(a - b); }}\n"
            ));
            s.push_str(&format!(
                "static inline {ty} levy_mul_{suf}({ty} a, {ty} b) {{ return {prod}; }}\n"
            ));
            s.push_str(&format!(
                "static inline {ty} levy_wrap_add_{suf}({ty} a, {ty} b) {{ return ({ty})(a + b); }}\n"
            ));
            s.push_str(&format!(
                "static inline {ty} levy_wrap_sub_{suf}({ty} a, {ty} b) {{ return ({ty})(a - b); }}\n"
            ));
            s.push_str(&format!(
                "static inline {ty} levy_wrap_mul_{suf}({ty} a, {ty} b) {{ return {prod}; }}\n"
            ));
            s.push_str(&format!(
                "static inline {ty} levy_neg_{suf}({ty} a) {{ return ({ty})(0u - a); }}\n"
            ));
            s.push_str(&format!(
                "static inline {ty} levy_wrap_neg_{suf}({ty} a) {{ return ({ty})(0u - a); }}\n"
            ));
            s.push_str(&format!(
                "static inline {ty} levy_div_{suf}({ty} a, {ty} b, const char *file, int line) {{\n  if (b == 0) levy_divzero_abort(file, line);\n  return ({ty})(a / b);\n}}\n"
            ));
            s.push_str(&format!(
                "static inline {ty} levy_mod_{suf}({ty} a, {ty} b, const char *file, int line) {{\n  if (b == 0) levy_divzero_abort(file, line);\n  return ({ty})(a % b);\n}}\n"
            ));
        }
        s
    }

    fn cast_helpers(&self) -> String {
        let ints: [(&str, &str, &str, &str, &str, bool, u32); 10] = [
            ("i8", "int8_t", "uint8_t", "INT8_MIN", "INT8_MAX", true, 8),
            ("i16", "int16_t", "uint16_t", "INT16_MIN", "INT16_MAX", true, 16),
            ("i32", "int32_t", "uint32_t", "INT32_MIN", "INT32_MAX", true, 32),
            ("i64", "int64_t", "uint64_t", "INT64_MIN", "INT64_MAX", true, 64),
            ("isize", "intptr_t", "uintptr_t", "INTPTR_MIN", "INTPTR_MAX", true, 64),
            ("u8", "uint8_t", "uint8_t", "0", "UINT8_MAX", false, 8),
            ("u16", "uint16_t", "uint16_t", "0", "UINT16_MAX", false, 16),
            ("u32", "uint32_t", "uint32_t", "0", "UINT32_MAX", false, 32),
            ("u64", "uint64_t", "uint64_t", "0", "UINT64_MAX", false, 64),
            ("usize", "uintptr_t", "uintptr_t", "0", "UINTPTR_MAX", false, 64),
        ];
        let mut s = String::new();
        s.push_str("static inline _Noreturn void levy_cast_abort(const char *file, int line) {\n");
        s.push_str("    levy_slice m; m.data = (void *)\"numeric cast out of range\"; m.len = 25;\n");
        s.push_str("    levy_runtime_abort(m, file, line);\n    abort();\n}\n\n");
        // Integer -> integer casts.
        for (fs, fty, futy, _fmn, _fmx, fsigned, fbits) in ints.iter().copied() {
            for (ts, tty, tuty, tmn, tmx, tsigned, tbits) in ints.iter().copied() {
                let _ = futy;
                let sv_decl = if fsigned { format!("int64_t sv = (int64_t)v;") } else { "int64_t sv = 0;".to_string() };
                let uv_decl = if fsigned { "uint64_t uv = (uint64_t)(int64_t)v;".to_string() } else { "uint64_t uv = (uint64_t)v;".to_string() };
                let check = if tsigned {
                    if fsigned {
                        format!("if (check && (sv < ({})) ) levy_cast_abort(f, l);\n    if (check && (sv > ({}))) levy_cast_abort(f, l);", tmn, tmx)
                    } else {
                        format!("if (check && (uv > (uint64_t)({}))) levy_cast_abort(f, l);", tmx)
                    }
                } else if fsigned {
                    if tbits == 64 {
                        "if (check && sv < 0) levy_cast_abort(f, l);".to_string()
                    } else {
                        format!("if (check && (sv < 0 || uv > (uint64_t)({}))) levy_cast_abort(f, l);", tmx)
                    }
                } else {
                    if tbits < fbits {
                        format!("if (check && (uv > (uint64_t)({}))) levy_cast_abort(f, l);", tmx)
                    } else {
                        "(void)check; check = false;".to_string()
                    }
                };
                let ret = if tsigned {
                    format!("{tuty} w = ({tuty})uv; {tty} out; memcpy(&out, &w, sizeof out); return out;")
                } else {
                    format!("return ({tty})uv;")
                };
                s.push_str(&format!(
                    "static inline {tty} levy_cast_{fs}_{ts}({fty} v, bool check, const char *f, int l) {{\n    (void)f; (void)l; (void)check;\n    {sv_decl}\n    {uv_decl}\n    (void)sv; (void)uv;\n    {check}\n    {ret}\n}}\n"
                ));
            }
        }
        // Float -> integer: saturating, NaN -> 0 (author decision).
        for (ffs, ffty) in [("f32", "float"), ("f64", "double")] {
            for (ts, tty, _tuty, tmn, tmx, tsigned, _) in ints.iter().copied() {
                let lo = if tsigned { format!("(long double)({})", tmn) } else { "(long double)0".to_string() };
                let hi = format!("(long double)({})", tmx);
                let conv = if tsigned { "return (T)(int64_t)v;" } else { "return (T)(uint64_t)v;" }.replace("T", tty);
                s.push_str(&format!(
                    "static inline {tty} levy_cast_{ffs}_{ts}({ffty} v, bool check, const char *f, int l) {{\n    (void)check; (void)f; (void)l;\n    if (v != v) return ({tty})0;\n    if ((long double)v <= {lo}) return ({tty})({tmn});\n    if ((long double)v >= {hi}) return ({tty})({tmx});\n    {conv}\n}}\n"
                ));
            }
        }
        // Integer -> float.
        for (fs, fty, _, _, _, _, _) in ints.iter().copied() {
            for (tfs, tfty) in [("f32", "float"), ("f64", "double")] {
                s.push_str(&format!(
                    "static inline {tfty} levy_cast_{fs}_{tfs}({fty} v, bool check, const char *f, int l) {{\n    (void)check; (void)f; (void)l; return ({tfty})v;\n}}\n"
                ));
            }
        }
        for (fs, fty) in [("f32", "float"), ("f64", "double")] {
            for (ts, tty) in [("f32", "float"), ("f64", "double")] {
                s.push_str(&format!(
                    "static inline {tty} levy_cast_{fs}_{ts}({fty} v, bool check, const char *f, int l) {{\n    (void)check; (void)f; (void)l; return ({tty})v;\n}}\n"
                ));
            }
        }
        // Bool conversions.
        for (ts, tty, _, _, _, _, _) in ints.iter().copied() {
            s.push_str(&format!("static inline {tty} levy_cast_bool_{ts}(bool v, bool check, const char *f, int l) {{ (void)check; (void)f; (void)l; return ({tty})(v ? 1 : 0); }}\n"));
            s.push_str(&format!("static inline bool levy_cast_{ts}_bool({tty} v, bool check, const char *f, int l) {{ (void)check; (void)f; (void)l; return v != 0; }}\n"));
        }
        for (fs, fty) in [("f32", "float"), ("f64", "double")] {
            s.push_str(&format!("static inline bool levy_cast_{fs}_bool({fty} v, bool check, const char *f, int l) {{ (void)check; (void)f; (void)l; return v != 0.0; }}\n"));
            s.push_str(&format!("static inline {fty} levy_cast_bool_{fs}(bool v, bool check, const char *f, int l) {{ (void)check; (void)f; (void)l; return v ? 1.0 : 0.0; }}\n"));
        }
        s.push('\n');
        s
    }

    fn emit_prototype(&mut self, f: &IrFunction) {
        let ret = c_type(f.ret);
        let params = self.param_list(f);
        self.out.push_str(&format!("{} {}({});\n", ret, f.c_name, params));
    }

    fn param_list(&self, f: &IrFunction) -> String {
        let mut parts = vec!["levy_ctx *ctx".to_string()];
        for p in &f.params {
            let name = self.local_c_name(p.local);
            parts.push(format!("{} {}", c_type(p.ty), name));
        }
        if f.params.is_empty() {
            parts.push("void".to_string());
        }
        let _ = parts;
        // `ctx` is always present; avoid emitting `void` alongside it.
        let mut out = vec!["levy_ctx *ctx".to_string()];
        for p in &f.params {
            out.push(format!("{} {}", c_type(p.ty), self.local_c_name(p.local)));
        }
        out.join(", ")
    }

    fn local_c_name(&self, id: u32) -> String {
        match self.local_map.get(&id) {
            Some(l) => format!("levy_l{}_{}", id, levy_ir::sanitize(&l.name)),
            None => format!("levy_l{}", id),
        }
    }

    fn local_type(&self, id: u32) -> IrType {
        self.local_map.get(&id).map(|l| l.ty).unwrap_or(IrType::I64)
    }

    fn tmp_name(&mut self, hint: &str) -> String {
        let n = self.tmp;
        self.tmp += 1;
        format!("levy_t{}_{}", n, hint)
    }

    fn line(depth: usize, s: &str) -> String {
        format!("{}{}\n", "    ".repeat(depth), s)
    }

    fn source_loc(&self, span: Span) -> (u32, String) {
        if span.is_dummy() {
            return (1, "<generated>".to_string());
        }
        let (line, _) = self.sm.line_col(span);
        let name = self
            .sm
            .file(span.source)
            .and_then(|f| f.path.as_ref().map(|p| p.display().to_string()))
            .unwrap_or_else(|| self.sm.file_name(span.source).to_string());
        (line, name)
    }

    fn emit_line_directive(&mut self, span: Span, depth: usize) {
        if let Some(loc) = self.current_loc_for(span) {
            self.out.push_str(&format!(
                "{}#line {} \"{}\"\n",
                "    ".repeat(depth),
                loc.0,
                escape_c_string(&loc.1)
            ));
        }
    }

    fn current_loc_for(&self, span: Span) -> Option<(u32, String)> {
        if span.is_dummy() {
            None
        } else {
            Some(self.source_loc(span))
        }
    }

    fn emit_function(&mut self, f: &IrFunction) {
        self.tmp = 0;
        let ret = c_type(f.ret);
        let params = self.param_list(f);
        self.emit_line_directive(f.signature_span, 0);
        self.out.push_str(&format!("{} {}({}) {{\n", ret, f.c_name, params));
        self.out.push_str("    (void)ctx;\n");
        for p in &f.params {
            self.out.push_str(&format!("    (void){};\n", self.local_c_name(p.local)));
        }
        let mut lines = Vec::new();
        if let Some(body) = &f.body {
            self.emit_block(body, 1, &mut lines);
            if let Some(tail) = &body.tail {
                let t = self.emit_expr(tail, 1);
                lines.extend(t.pre);
                if f.ret == IrType::Unit {
                    lines.push(Self::line(1, &format!("(void)({});", t.code)));
                    lines.push(Self::line(1, "return;"));
                } else {
                    lines.push(Self::line(
                        1,
                        &format!("return ({})({});", ret, t.code),
                    ));
                }
            } else if f.ret == IrType::Unit {
                lines.push(Self::line(1, "return;"));
            } else {
                lines.push(Self::line(1, &format!("return ({})({});", ret, zero_value(f.ret))));
            }
        }
        for l in lines {
            self.out.push_str(&l);
        }
        self.out.push_str("}\n\n");
    }

    fn emit_main_wrapper(&mut self) {
        let entry = self.prog.entry().expect("entry checked");
        let cname = entry.c_name.clone();
        let ret = entry.ret;
        self.out.push_str("int levy_main(levy_ctx *ctx, int argc, char **argv) {\n");
        self.out.push_str("    (void)argc; (void)argv;\n");
        if ret == IrType::Unit || ret == IrType::Never {
            self.out.push_str(&format!("    {}(ctx);\n", cname));
            self.out.push_str("    return 0;\n");
        } else {
            self.out.push_str(&format!(
                "    return (int)({})({}(ctx));\n",
                c_type(ret),
                cname
            ));
        }
        self.out.push_str("}\n\n");
        self.out.push_str("int main(int argc, char **argv) {\n");
        self.out.push_str("    levy_ctx ctx;\n");
        self.out.push_str("    if (!levy_ctx_init(&ctx, 0, 0)) {\n");
        self.out.push_str("        fputs(\"levy runtime error: failed to initialize context\\n\", stderr);\n");
        self.out.push_str("        return 1;\n");
        self.out.push_str("    }\n");
        self.out.push_str("    int rc = levy_main(&ctx, argc, argv);\n");
        self.out.push_str("    levy_ctx_destroy(&ctx);\n");
        self.out.push_str("    return rc;\n");
        self.out.push_str("}\n");
    }

    fn emit_block(&mut self, b: &IrBlock, depth: usize, lines: &mut Vec<String>) {
        for s in &b.stmts {
            self.emit_stmt(s, depth, lines);
        }
    }

    /// Emit a loop body: statements plus any trailing expression evaluated for
    /// effect (e.g. an `if cond { break; }` parsed as a block tail).
    fn emit_loop_body(&mut self, b: &IrBlock, depth: usize, lines: &mut Vec<String>) {
        self.emit_block(b, depth, lines);
        if let Some(t) = &b.tail {
            let e = self.emit_expr(t, depth);
            lines.extend(e.pre);
            if !e.code.is_empty() {
                lines.push(Self::line(depth, &format!("(void)({});", e.code)));
            }
        }
    }

    fn emit_stmt(&mut self, stmt: &IrStmt, depth: usize, lines: &mut Vec<String>) {
        match stmt {
            IrStmt::Let { local, init, span } => {
                let ty = self.local_type(*local);
                let name = self.local_c_name(*local);
                if let Some(init) = init {
                    let e = self.emit_expr(init, depth);
                    lines.extend(e.pre);
                    let val = if init.ty != ty && ty != IrType::SliceU8 {
                        format!("({})({})", c_type(ty), e.code)
                    } else {
                        e.code
                    };
                    let _ = span;
                    lines.push(Self::line(depth, &format!("{} {} = {};", c_type(ty), name, val)));
                } else {
                    lines.push(Self::line(
                        depth,
                        &format!("{} {} = {};", c_type(ty), name, zero_value(ty)),
                    ));
                }
                lines.push(Self::line(depth, &format!("(void){};", name)));
            }
            IrStmt::Assign { local, op, rhs, span } => {
                let _ = span;
                let ty = self.local_type(*local);
                let name = self.local_c_name(*local);
                if *op == AssignOp::Eq {
                    let e = self.emit_expr(rhs, depth);
                    lines.extend(e.pre);
                    let val = if e.ty != ty && ty != IrType::SliceU8 {
                        format!("({})({})", c_type(ty), e.code)
                    } else {
                        e.code
                    };
                    lines.push(Self::line(depth, &format!("{} = {};", name, val)));
                } else {
                    let old = self.tmp_name("old");
                    lines.push(Self::line(
                        depth,
                        &format!("{} {} = {};", c_type(ty), old, name),
                    ));
                    let e = self.emit_expr(rhs, depth);
                    lines.extend(e.pre);
                    let rv = self.tmp_name("rhs");
                    lines.push(Self::line(
                        depth,
                        &format!("{} {} = ({})({});", c_type(ty), rv, c_type(ty), e.code),
                    ));
                    let bop = match op {
                        AssignOp::Add => BinOp::Add,
                        AssignOp::Sub => BinOp::Sub,
                        AssignOp::Mul => BinOp::Mul,
                        AssignOp::Div => BinOp::Div,
                        AssignOp::Rem => BinOp::Rem,
                        AssignOp::BitAnd => BinOp::BitAnd,
                        AssignOp::BitOr => BinOp::BitOr,
                        AssignOp::BitXor => BinOp::BitXor,
                        AssignOp::Shl => BinOp::Shl,
                        AssignOp::Shr => BinOp::Shr,
                        AssignOp::Eq => unreachable!(),
                    };
                    let expr = self.calc_binary(bop, ty, &old, &rv, depth);
                    lines.push(Self::line(depth, &format!("{} = {};", name, expr)));
                }
            }
            IrStmt::Expr { expr, span } => {
                let _ = span;
                let e = self.emit_expr(expr, depth);
                lines.extend(e.pre);
                if !e.code.is_empty() {
                    lines.push(Self::line(depth, &format!("(void)({});", e.code)));
                }
            }
            IrStmt::Return { expr, span } => {
                let _ = span;
                if let Some(expr) = expr {
                    let e = self.emit_expr(expr, depth);
                    lines.extend(e.pre);
                    if e.ty == IrType::Unit {
                        lines.push(Self::line(depth, "(void)(0);"));
                    } else {
                        lines.push(Self::line(depth, &format!("return {};", e.code)));
                    }
                } else {
                    lines.push(Self::line(depth, "return;"));
                }
            }
            IrStmt::While { cond, body, span } => {
                let _ = span;
                let c = self.emit_expr(cond, depth);
                if c.pre.is_empty() {
                    lines.push(Self::line(depth, &format!("while ({}) {{", c.code)));
                    self.emit_loop_body(body, depth + 1, lines);
                    lines.push(Self::line(depth, "}"));
                } else {
                    lines.push(Self::line(depth, "while (1) {"));
                    lines.extend(c.pre.into_iter().map(|l| {
                        // pre was generated at `depth`; reindent one level deeper
                        format!("    {}", l)
                    }));
                    lines.push(Self::line(
                        depth + 1,
                        &format!("if (!({})) break;", c.code),
                    ));
                    self.emit_loop_body(body, depth + 1, lines);
                    lines.push(Self::line(depth, "}"));
                }
            }
            IrStmt::ForRange { local, start, end, inclusive, body, span } => {
                let _ = span;
                let ty = self.local_type(*local);
                let name = self.local_c_name(*local);
                let s = self.emit_expr(start, depth);
                lines.extend(s.pre);
                let stmp = self.tmp_name("start");
                lines.push(Self::line(
                    depth,
                    &format!("{} {} = ({})({});", c_type(ty), stmp, c_type(ty), s.code),
                ));
                let e = self.emit_expr(end, depth);
                lines.extend(e.pre);
                let etmp = self.tmp_name("end");
                lines.push(Self::line(
                    depth,
                    &format!("{} {} = ({})({});", c_type(ty), etmp, c_type(ty), e.code),
                ));
                lines.push(Self::line(
                    depth,
                    &format!("{} {} = {};", c_type(ty), name, stmp),
                ));
                lines.push(Self::line(depth, "(void){};", ));
                lines.pop();
                lines.push(Self::line(depth, "for (;;) {"));
                let cmp = if *inclusive { "<=" } else { "<" };
                lines.push(Self::line(
                    depth + 1,
                    &format!("if (!({} {} {})) break;", name, cmp, etmp),
                ));
                self.emit_loop_body(body, depth + 1, lines);
                if *inclusive {
                    lines.push(Self::line(
                        depth + 1,
                        &format!("if ({} == {}) break;", name, etmp),
                    ));
                }
                lines.push(Self::line(
                    depth + 1,
                    &format!("{} = ({})({} + 1);", name, c_type(ty), name),
                ));
                lines.push(Self::line(depth, "}"));
            }
            IrStmt::Loop { body, span } => {
                let _ = span;
                lines.push(Self::line(depth, "for (;;) {"));
                self.emit_loop_body(body, depth + 1, lines);
                lines.push(Self::line(depth, "}"));
            }
            IrStmt::Break { .. } => lines.push(Self::line(depth, "break;")),
            IrStmt::Continue { .. } => lines.push(Self::line(depth, "continue;")),
        }
    }

    fn emit_expr(&mut self, e: &IrExpr, depth: usize) -> Emit {
        let mut pre = Vec::new();
        let code = match &e.kind {
            IrExprKind::Error => "0".to_string(),
            IrExprKind::Int(v) => c_int_literal(*v, e.ty),
            IrExprKind::Float(v) => c_float_literal(*v, e.ty),
            IrExprKind::Char(c) => format!("(({})(UINT32_C({})))", c_type(e.ty), c),
            IrExprKind::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
            IrExprKind::Str(id) => {
                let len = self.prog.strings.get(*id).map(|s| s.len()).unwrap_or(0);
                format!("((levy_slice){{ (void *)levy_str_{}, {} }})", id, len)
            }
            IrExprKind::Local(id) => self.local_c_name(*id),
            IrExprKind::Unary { op, expr } => {
                if *op == UnaryOp::Neg {
                    if let IrExprKind::Int(v) = &expr.kind {
                        if e.ty.is_signed() {
                            let bits = bits_of(e.ty);
                            let (_mn, _) = int_limits(e.ty);
                            let min_mag = 1u64 << (bits - 1);
                            if *v == min_mag {
                                // -(MAX) - 1 written without overflowing a C literal.
                                let (_, mx) = int_limits(e.ty);
                                format!("(({}) -((({}){}) + 1))", c_type(e.ty), c_type(e.ty), mx)
                            } else {
                                format!("(({})(-(({}){})))", c_type(e.ty), c_type(e.ty), c_int_literal(*v, e.ty))
                            }
                        } else {
                            let inner = self.emit_expr(expr, depth);
                            pre.extend(inner.pre);
                            c_unary_neg(&inner.code, e.ty)
                        }
                    } else {
                        let inner = self.emit_expr(expr, depth);
                        pre.extend(inner.pre);
                        c_unary_neg(&inner.code, e.ty)
                    }
                } else {
                    let inner = self.emit_expr(expr, depth);
                    pre.extend(inner.pre);
                    match op {
                        UnaryOp::Not => format!("(!({}))", inner.code),
                        UnaryOp::BitNot => {
                            if e.ty.is_int() {
                                format!("(({})(~({})))", c_type(e.ty), inner.code)
                            } else {
                                format!("(~({}))", inner.code)
                            }
                        }
                        UnaryOp::Neg => c_unary_neg(&inner.code, e.ty),
                        UnaryOp::Deref => format!("(*({}))", inner.code),
                        UnaryOp::Addr | UnaryOp::AddrConst => format!("(&({}))", inner.code),
                    }
                }
            }
            IrExprKind::Binary { op, lhs, rhs } => {
                if *op == BinOp::And || *op == BinOp::Or {
                    let l = self.emit_expr(lhs, depth);
                    pre.extend(l.pre);
                    let b = self.tmp_name("sc");
                    pre.push(Self::line(depth, &format!("bool {} = ({});", b, l.code)));
                    let cond = if *op == BinOp::And {
                        format!("if ({}) {{", b)
                    } else {
                        format!("if (!({})) {{", b)
                    };
                    pre.push(Self::line(depth, &cond));
                    let r = self.emit_expr(rhs, depth + 1);
                    pre.extend(r.pre);
                    pre.push(Self::line(depth + 1, &format!("{} = ({});", b, r.code)));
                    pre.push(Self::line(depth, "}"));
                    b
                } else {
                    let l = self.emit_expr(lhs, depth);
                    pre.extend(l.pre);
                    let lt = l.ty;
                    let ltmp = self.tmp_name("l");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", c_type(lt), ltmp, l.code),
                    ));
                    let r = self.emit_expr(rhs, depth);
                    pre.extend(r.pre);
                    let rt = r.ty;
                    let rtmp = self.tmp_name("r");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", c_type(rt), rtmp, r.code),
                    ));
                    self.calc_binary_expr(*op, e.ty, lt, &ltmp, rt, &rtmp, depth, &mut pre)
                }
            }
            IrExprKind::Cast { expr, from, to, mode } => {
                let inner = self.emit_expr(expr, depth);
                pre.extend(inner.pre);
                let f = type_suffix(*from);
                let t = type_suffix(*to);
                let check = match mode {
                    levy_ir::CastMode::As => "LEVY_CHECKS != 0",
                    levy_ir::CastMode::AlwaysChecked => "true",
                    levy_ir::CastMode::AlwaysWrap => "false",
                };
                if matches!(from, IrType::CPtr | IrType::SliceU8 | IrType::Unit | IrType::Never)
                    || matches!(to, IrType::CPtr | IrType::SliceU8 | IrType::Unit | IrType::Never)
                {
                    format!("(({})({}))", c_type(*to), inner.code)
                } else {
                    format!("levy_cast_{}_{}(({})({}), {}, __FILE__, __LINE__)", f, t, c_type(*from), inner.code, check)
                }
            }
            IrExprKind::Call { def_id, args } => {
                let mut arg_codes = Vec::new();
                for a in args {
                    let av = self.emit_expr(a, depth);
                    pre.extend(av.pre);
                    let tmp = self.tmp_name("arg");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", c_type(av.ty), tmp, av.code),
                    ));
                    arg_codes.push(tmp);
                }
                let cname = self
                    .funcs
                    .get(def_id)
                    .cloned()
                    .unwrap_or_else(|| format!("levy_missing_fn_{}", def_id));
                let mut all = vec!["ctx".to_string()];
                all.extend(arg_codes);
                if e.ty == IrType::Unit || e.ty == IrType::Never {
                    pre.push(Self::line(depth, &format!("{}({});", cname, all.join(", "))));
                    String::new()
                } else {
                    format!("{}({})", cname, all.join(", "))
                }
            }
            IrExprKind::Builtin { kind, args } => {
                self.emit_builtin(*kind, args, e.ty, depth, &mut pre)
            }
            IrExprKind::If { cond, then_block, else_branch } => {
                self.emit_if_expr(cond, then_block, else_branch.as_deref(), e.ty, depth, &mut pre)
            }
            IrExprKind::Block(b) => {
                let mut body_lines = Vec::new();
                self.emit_block(b, depth, &mut body_lines);
                pre.extend(body_lines);
                if let Some(tail) = &b.tail {
                    let t = self.emit_expr(tail, depth);
                    pre.extend(t.pre);
                    if e.ty == IrType::Unit || e.ty == IrType::Never {
                        if !t.code.is_empty() {
                            pre.push(Self::line(depth, &format!("(void)({});", t.code)));
                        }
                        String::new()
                    } else {
                        let tmp = self.tmp_name("blk");
                        pre.push(Self::line(
                            depth,
                            &format!("{} {} = ({});", c_type(e.ty), tmp, t.code),
                        ));
                        tmp
                    }
                } else if e.ty == IrType::Unit || e.ty == IrType::Never {
                    String::new()
                } else {
                    let tmp = self.tmp_name("blk");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = {};", c_type(e.ty), tmp, zero_value(e.ty)),
                    ));
                    tmp
                }
            }
        };
        Emit { pre, code, ty: e.ty }
    }

    fn emit_if_expr(
        &mut self,
        cond: &IrExpr,
        then_block: &IrBlock,
        else_branch: Option<&IrExpr>,
        ty: IrType,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let c = self.emit_expr(cond, depth);
        pre.extend(c.pre);
        let ctmp = self.tmp_name("cond");
        pre.push(Self::line(depth, &format!("bool {} = ({});", ctmp, c.code)));
        if ty == IrType::Unit || ty == IrType::Never {
            pre.push(Self::line(depth, &format!("if ({}) {{", ctmp)));
            self.emit_block(then_block, depth + 1, pre);
            if let Some(t) = &then_block.tail {
                let tv = self.emit_expr(t, depth + 1);
                pre.extend(tv.pre);
                if !tv.code.is_empty() {
                    pre.push(Self::line(depth + 1, &format!("(void)({});", tv.code)));
                }
            }
                if let Some(eb) = else_branch {
                pre.push(Self::line(depth, "} else {"));
                self.emit_else_value(eb, None, depth + 1, pre);
                pre.push(Self::line(depth, "}"));
            } else {
                pre.push(Self::line(depth, "}"));
            }
            String::new()
        } else {
            let tmp = self.tmp_name("ifres");
            pre.push(Self::line(
                depth,
                &format!("{} {} = {};", c_type(ty), tmp, zero_value(ty)),
            ));
            pre.push(Self::line(depth, &format!("if ({}) {{", ctmp)));
            self.emit_block(then_block, depth + 1, pre);
            if let Some(t) = &then_block.tail {
                let tv = self.emit_expr(t, depth + 1);
                pre.extend(tv.pre);
                pre.push(Self::line(
                    depth + 1,
                    &format!("{} = ({})({});", tmp, c_type(ty), tv.code),
                ));
            }
            if let Some(eb) = else_branch {
                pre.push(Self::line(depth, "} else {"));
                self.emit_else_value(eb, Some((&tmp, ty)), depth + 1, pre);
                pre.push(Self::line(depth, "}"));
            } else {
                pre.push(Self::line(depth, "}"));
            }
            tmp
        }
    }

    fn emit_else_value(
        &mut self,
        eb: &IrExpr,
        target: Option<(&str, IrType)>,
        depth: usize,
        pre: &mut Vec<String>,
    ) {
        if let IrExprKind::Block(b) = &eb.kind {
            self.emit_block(b, depth, pre);
            if let Some(t) = &b.tail {
                let tv = self.emit_expr(t, depth);
                pre.extend(tv.pre);
                if let Some((tmp, ty)) = target {
                    pre.push(Self::line(
                        depth,
                        &format!("{} = ({})({});", tmp, c_type(ty), tv.code),
                    ));
                } else if !tv.code.is_empty() {
                    pre.push(Self::line(depth, &format!("(void)({});", tv.code)));
                }
            }
        } else {
            let ev = self.emit_expr(eb, depth);
            pre.extend(ev.pre);
            if let Some((tmp, ty)) = target {
                pre.push(Self::line(
                    depth,
                    &format!("{} = ({})({});", tmp, c_type(ty), ev.code),
                ));
            } else if !ev.code.is_empty() {
                pre.push(Self::line(depth, &format!("(void)({});", ev.code)));
            }
        }
    }

    fn emit_builtin(
        &mut self,
        kind: BuiltinKind,
        args: &[IrExpr],
        ty: IrType,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        match kind {
            BuiltinKind::Print | BuiltinKind::Println | BuiltinKind::Eprintln => {
                let f = match kind {
                    BuiltinKind::Print => "stdout",
                    BuiltinKind::Println => "stdout",
                    BuiltinKind::Eprintln => "stderr",
                    _ => "stdout",
                };
                if let Some(a) = args.first() {
                    let av = self.emit_expr(a, depth);
                    pre.extend(av.pre);
                    let tmp = self.tmp_name("str");
                    pre.push(Self::line(
                        depth,
                        &format!("levy_slice {} = ({});", tmp, av.code),
                    ));
                    pre.push(Self::line(depth, &format!("levy_emit_bytes({}, {});", tmp, f)));
                }
                if kind != BuiltinKind::Print {
                    pre.push(Self::line(depth, &format!("levy_emit_nl({});", f)));
                }
                String::new()
            }
            BuiltinKind::Str => {
                let buf = self.tmp_name("sb");
                let pos = self.tmp_name("sp");
                pre.push(Self::line(depth, &format!("char {}[1024];", buf)));
                pre.push(Self::line(depth, &format!("{}[0] = '\\0';", buf)));
                pre.push(Self::line(depth, &format!("int {} = 0;", pos)));
                for a in args {
                    let is_char = matches!(a.kind, IrExprKind::Char(_));
                    let av = self.emit_expr(a, depth);
                    pre.extend(av.pre);
                    let tmp = self.tmp_name("sa");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", c_type(av.ty), tmp, av.code),
                    ));
                    let append = if is_char {
                        format!(
                            "{} = levy_buf_append_char({}, sizeof {}, {}, (uint32_t){});",
                            pos, buf, buf, pos, tmp
                        )
                    } else {
                    match av.ty {
                        IrType::SliceU8 => format!(
                            "{} = levy_buf_append_slice({}, sizeof {}, {}, {});",
                            pos, buf, buf, pos, tmp
                        ),
                        IrType::Bool => format!(
                            "{} = levy_buf_append_bool({}, sizeof {}, {}, {});",
                            pos, buf, buf, pos, tmp
                        ),
                        IrType::F32 => format!(
                            "{} = levy_buf_append_f32({}, sizeof {}, {}, {});",
                            pos, buf, buf, pos, tmp
                        ),
                        IrType::F64 => format!(
                            "{} = levy_buf_append_f64({}, sizeof {}, {}, {});",
                            pos, buf, buf, pos, tmp
                        ),
                        t if t.is_signed() => format!(
                            "{} = levy_buf_append_i64({}, sizeof {}, {}, (int64_t){});",
                            pos, buf, buf, pos, tmp
                        ),
                        t if t.is_unsigned() => format!(
                            "{} = levy_buf_append_u64({}, sizeof {}, {}, (uint64_t){});",
                            pos, buf, buf, pos, tmp
                        ),
                        _ => format!(
                            "{} = levy_buf_append_slice({}, sizeof {}, {}, {});",
                            pos, buf, buf, pos, tmp
                        ),
                    }
                    };
                    pre.push(Self::line(depth, &append));
                }
                format!(
                    "((levy_slice){{ (void *){}, (int64_t){} }})",
                    buf, pos
                )
            }
            BuiltinKind::Abort => {
                for a in args {
                    let av = self.emit_expr(a, depth);
                    pre.extend(av.pre);
                    if av.ty == IrType::Unit {
                        continue;
                    }
                    let tmp = self.tmp_name("ab");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", c_type(av.ty), tmp, av.code),
                    ));
                    pre.push(Self::line(depth, "(void)0;"));
                }
                pre.push(Self::line(depth, "levy_plain_abort(__FILE__, __LINE__);"));
                String::new()
            }
            BuiltinKind::Exit => {
                for a in args {
                    let av = self.emit_expr(a, depth);
                    pre.extend(av.pre);
                    let tmp = self.tmp_name("ex");
                    pre.push(Self::line(
                        depth,
                        &format!("int {} = (int)({});", tmp, av.code),
                    ));
                    pre.push(Self::line(depth, &format!("exit({});", tmp)));
                }
                if args.is_empty() {
                    pre.push(Self::line(depth, "exit(0);"));
                }
                String::new()
            }
            BuiltinKind::Some | BuiltinKind::Ok | BuiltinKind::Err => {
                let _ = ty;
                "0".to_string()
            }
        }
    }

    fn calc_binary(
        &mut self,
        op: BinOp,
        ty: IrType,
        a: &str,
        b: &str,
        depth: usize,
    ) -> String {
        let mut dummy = Vec::new();
        self.calc_binary_expr(op, ty, ty, a, ty, b, depth, &mut dummy)
    }

    fn calc_binary_expr(
        &mut self,
        op: BinOp,
        ty: IrType,
        lt: IrType,
        a: &str,
        rt: IrType,
        b: &str,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let ct = c_type(ty);
        match op {
            BinOp::Add | BinOp::AddWrap | BinOp::Sub | BinOp::SubWrap | BinOp::Mul | BinOp::MulWrap => {
                if ty.is_float() {
                    let sym = match op {
                        BinOp::Add | BinOp::AddWrap => "+",
                        BinOp::Sub | BinOp::SubWrap => "-",
                        _ => "*",
                    };
                    return format!("({}{}{})", a, sym, b);
                }
                let wrap = matches!(op, BinOp::AddWrap | BinOp::SubWrap | BinOp::MulWrap);
                let base = match op {
                    BinOp::Add | BinOp::AddWrap => "add",
                    BinOp::Sub | BinOp::SubWrap => "sub",
                    _ => "mul",
                };
                if wrap {
                    format!("levy_wrap_{}_{}({}, {})", base, type_suffix(ty), a, b)
                } else if ty.is_signed() {
                    format!(
                        "levy_{}_{}({}, {}, __FILE__, __LINE__)",
                        base,
                        type_suffix(ty),
                        a,
                        b
                    )
                } else {
                    format!("levy_{}_{}({}, {})", base, type_suffix(ty), a, b)
                }
            }
            BinOp::Div | BinOp::Rem => {
                let base = if op == BinOp::Div { "div" } else { "mod" };
                if ty.is_float() {
                    if op == BinOp::Rem {
                        return format!("(({})(levy_fmod_euclid((double)({}), (double)({}), __FILE__, __LINE__)))", ct, a, b);
                    }
                    pre.push(Self::line(
                        depth,
                        &format!("if ({} == 0) levy_divzero_abort(__FILE__, __LINE__);", b),
                    ));
                    return format!("({}/{})", a, b);
                }
                format!(
                    "levy_{}_{}({}, {}, __FILE__, __LINE__)",
                    base,
                    type_suffix(ty),
                    a,
                    b
                )
            }
            BinOp::Shl => {
                let bits = bits_of(ty);
                let mask = bits - 1;
                let ut = unsigned_type(ty);
                format!(
                    "(({})(({})((({}){}) << ((unsigned){} & {}u))))",
                    ct, ct, ut, a, b, mask
                )
            }
            BinOp::Shr => {
                let bits = bits_of(ty);
                let mask = bits - 1;
                if ty.is_signed() {
                    format!(
                        "(({})(({}) >> ((unsigned){} & {}u)))",
                        ct, a, b, mask
                    )
                } else {
                    let ut = unsigned_type(ty);
                    format!(
                        "(({})((({}){}) >> ((unsigned){} & {}u)))",
                        ct, ut, a, b, mask
                    )
                }
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                let sym = match op {
                    BinOp::BitAnd => "&",
                    BinOp::BitOr => "|",
                    _ => "^",
                };
                format!("(({})(({}) {} ({})))", ct, a, sym, b)
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let sym = match op {
                    BinOp::Lt => "<",
                    BinOp::Le => "<=",
                    BinOp::Gt => ">",
                    _ => ">=",
                };
                format!("(({}) {} ({}))", a, sym, b)
            }
            BinOp::Eq | BinOp::Ne => {
                if lt == IrType::SliceU8 || rt == IrType::SliceU8 {
                    let call = format!("levy_slice_eq({}, {})", a, b);
                    if op == BinOp::Eq {
                        call
                    } else {
                        format!("(!{})", call)
                    }
                } else {
                    let sym = if op == BinOp::Eq { "==" } else { "!=" };
                    format!("(({}) {} ({}))", a, sym, b)
                }
            }
            BinOp::And | BinOp::Or | BinOp::Coalesce => {
                let sym = if op == BinOp::And { "&&" } else { "||" };
                format!("(({}) {} ({}))", a, sym, b)
            }
        }
    }
}

struct Emit {
    pre: Vec<String>,
    code: String,
    ty: IrType,
}

fn zero_value(t: IrType) -> &'static str {
    match t {
        IrType::Unit | IrType::Never => "(void)0",
        IrType::Bool => "false",
        IrType::I8 | IrType::I16 | IrType::I32 | IrType::I64 | IrType::Isize => "0",
        IrType::U8 | IrType::U16 | IrType::U32 | IrType::U64 | IrType::Usize => "0",
        IrType::F32 | IrType::F64 => "0.0",
        IrType::CPtr => "NULL",
        IrType::SliceU8 => "((levy_slice){ NULL, 0 })",
    }
}

fn c_unary_neg(code: &str, ty: IrType) -> String {
    if ty.is_float() {
        format!("(-({}))", code)
    } else if ty.is_signed() {
        format!("levy_neg_{}({}, __FILE__, __LINE__)", type_suffix(ty), code)
    } else if ty.is_unsigned() {
        format!("levy_neg_{}({})", type_suffix(ty), code)
    } else {
        format!("(-({}))", code)
    }
}

fn c_int_literal(v: u64, ty: IrType) -> String {
    if ty.is_signed() {
        if v <= i64::MAX as u64 {
            format!("(({})INT64_C({}))", c_type(ty), v)
        } else {
            // Negative literal magnitudes are handled by the Unary Neg special case.
            format!("(({})UINT64_C({}))", c_type(ty), v)
        }
    } else if ty.is_unsigned() {
        format!("(({})UINT64_C({}))", c_type(ty), v)
    } else {
        format!("(({})UINT64_C({}))", c_type(ty), v)
    }
}

fn c_float_literal(v: f64, ty: IrType) -> String {
    let s = format!("{}", v);
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        format!("({}{}.0)", if ty == IrType::F32 { "(float)" } else { "(double)" }, s)
    } else {
        format!("({}{})", if ty == IrType::F32 { "(float)" } else { "(double)" }, s)
    }
}

fn escape_c_string(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 32 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Debug helper for tests and `--emit-ir` consumers.
pub fn debug_ir(prog: &IrProgram) -> String {
    dump_ir(prog)
}
