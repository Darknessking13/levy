//! Portable C11 code generation for the M5 subset of Levy.
//!
//! The generated translation unit includes `levy_rt.h` and `levy_contract.h`,
//! uses `levy_`-prefixed identifiers, emits `#line` directives mapped to Levy
//! source spans, and keeps all signed arithmetic free of C undefined behavior:
//! debug builds check overflow, release builds wrap through unsigned types,
//! Euclidean `%` and division-by-zero checks are implemented explicitly.

use levy_ast::{AssignOp, BinOp, UnaryOp};
use levy_diag::{Diagnostic, SourceMap, Span};
use levy_ir::{
    array_like_info, dump_ir, ArrayLikeInfo, ArrayLikeKind, IrAggKind, IrBlock, IrExpr, IrExprKind,
    IrFunction, IrPattern, IrPlace, IrProgram, IrStmt, IrType,
};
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
        IrType::Agg(_) => "levy_aggregate",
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
        IrType::Agg(_) => "agg",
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
        s.push_str("/* Generated by levyc (C11 backend). Do not edit by hand. */\n");
        s.push_str("#if defined(__clang__)\n#pragma clang diagnostic ignored \"-Wunused-function\"\n#endif\n");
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
        s.push_str("#include <limits.h>
#include <stddef.h>\n");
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
        s.push_str(&self.packed_helpers());
        s.push_str(&self.arith_helpers());
        s.push_str(&self.cast_helpers());
        s.push_str(&self.aggregate_helpers());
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

static inline int levy_buf_append_lit(char *dst, size_t cap, int pos, const char *s) {
    if (s == NULL) return pos;
    levy_slice sl;
    sl.data = (void *)s;
    sl.len = (int64_t)strlen(s);
    return levy_buf_append_slice(dst, cap, pos, sl);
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

    fn place_root(&self, p: &IrPlace) -> (u32, u64) {
        match p {
            IrPlace::Local(id, _) => (*id, 0),
            IrPlace::Field { base, offset, .. } => {
                let (id, o) = self.place_root(base);
                (id, o + *offset)
            }
            IrPlace::TupleIndex { base, offset, .. } => {
                let (id, o) = self.place_root(base);
                (id, o + *offset)
            }
            IrPlace::Index { base, .. } => self.place_root(base),
        }
    }

    /// Return a C pointer expression to the storage of `place`, emitting any
    /// bounds-check/epilogue code into `pre`.
    fn emit_place_ptr(
        &mut self,
        p: &IrPlace,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> (String, IrType) {
        match p {
            IrPlace::Local(id, t) => {
                let name = self.local_c_name(*id);
                (format!("(&{})", name), *t)
            }
            IrPlace::Field { base, offset, ty } => {
                let (bp, _) = self.emit_place_ptr(base, depth, pre);
                (format!("((unsigned char *)({}) + {})", bp, offset), *ty)
            }
            IrPlace::TupleIndex { base, offset, ty, .. } => {
                let (bp, _) = self.emit_place_ptr(base, depth, pre);
                (format!("((unsigned char *)({}) + {})", bp, offset), *ty)
            }
            IrPlace::Index { base, index, elem_size, checked, ty } => {
                let (bp, bty) = self.emit_place_ptr(base, depth, pre);
                let info = array_like_info(&self.prog.aggregates, bty);
                let (data, len) = if let Some(info) = info {
                    self.base_parts_from_ptr(&bp, bty, info, depth, pre)
                } else {
                    (format!("(void *)({})", bp), "0".to_string())
                };
                let ixv = self.emit_expr(index, depth);
                pre.extend(ixv.pre);
                let itmp = self.tmp_name("idx");
                pre.push(Self::line(
                    depth,
                    &format!("int64_t {} = (int64_t)({});", itmp, ixv.code),
                ));
                if *checked {
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "if ({} < 0 || {} >= {}) levy_bounds_abort(__FILE__, __LINE__);",
                            itmp, itmp, len
                        ),
                    ));
                } else {
                    pre.push(Self::line(depth, &format!("(void)({});", len)));
                }
                (
                    format!(
                        "((unsigned char *)({}) + (size_t){} * (size_t){}u)",
                        data, itmp, elem_size
                    ),
                    *ty,
                )
            }
        }
    }

    fn base_parts_from_ptr(
        &mut self,
        bp: &str,
        bty: IrType,
        info: ArrayLikeInfo,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> (String, String) {
        match info.kind {
            ArrayLikeKind::Fixed(n) => (
                format!("((void *)({}) )", bp),
                format!("INT64_C({})", n),
            ),
            ArrayLikeKind::Bounded { len_size, .. } => {
                let len = self.tmp_name("len");
                let read = self.read_len_expr(len_size, &format!("(const unsigned char *)({})", bp));
                pre.push(Self::line(
                    depth,
                    &format!("int64_t {} = (int64_t)({});", len, read),
                ));
                (
                    format!("((void *)((unsigned char *)({}) + {}))", bp, len_size),
                    len,
                )
            }
            ArrayLikeKind::Slice => {
                if bty == IrType::SliceU8 {
                    let st = self.tmp_name("sl");
                    let data = self.tmp_name("data");
                    let len = self.tmp_name("len");
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "levy_slice {} = levy_read_slice((const unsigned char *)({}));",
                            st, bp
                        ),
                    ));
                    pre.push(Self::line(
                        depth,
                        &format!("void *{} = {}.data;", data, st),
                    ));
                    pre.push(Self::line(
                        depth,
                        &format!("int64_t {} = {}.len;", len, st),
                    ));
                    (data, len)
                } else {
                    let data = self.tmp_name("data");
                    let len = self.tmp_name("len");
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "void *{} = levy_read_cptr((const unsigned char *)({}) + 0);",
                            data, bp
                        ),
                    ));
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "int64_t {} = levy_read_i64((const unsigned char *)({}) + 8);",
                            len, bp
                        ),
                    ));
                    (data, len)
                }
            }
        }
    }

    fn emit_base_parts(
        &mut self,
        base: &IrExpr,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> Option<(String, String, ArrayLikeInfo)> {
        let info = array_like_info(&self.prog.aggregates, base.ty)?;
        let (sp, _) = self.emit_storage_ptr(base, depth, pre);
        let (data, len) = self.base_parts_from_ptr(&sp, base.ty, info, depth, pre);
        Some((data, len, info))
    }

    fn emit_storage_ptr(
        &mut self,
        e: &IrExpr,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> (String, IrType) {
        match &e.kind {
            IrExprKind::Local(id) => {
                let name = self.local_c_name(*id);
                (format!("(&{})", name), e.ty)
            }
            IrExprKind::PlaceRead(place) => self.emit_place_ptr(place, depth, pre),
            IrExprKind::Field { base, offset } => {
                let (bp, _) = self.emit_storage_ptr(base, depth, pre);
                (format!("((unsigned char *)({}) + {})", bp, offset), e.ty)
            }
            _ => {
                let ev = self.emit_expr(e, depth);
                pre.extend(ev.pre);
                if ev.ty == IrType::Unit || ev.ty == IrType::Never {
                    let tmp = self.tmp_name("st");
                    pre.push(Self::line(depth, &format!("unsigned char {} = 0;", tmp)));
                    pre.push(Self::line(depth, &format!("(void){};", tmp)));
                    return (format!("(&{})", tmp), e.ty);
                }
                let tmp = self.tmp_name("st");
                let cty = self.c_type(ev.ty);
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = {};", cty, tmp, ev.code),
                ));
                pre.push(Self::line(depth, &format!("(void){};", tmp)));
                (format!("(&{})", tmp), e.ty)
            }
        }
    }

    fn emit_make_slice(
        &mut self,
        ty: IrType,
        data: &str,
        len: &str,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        if ty == IrType::SliceU8 {
            return format!(
                "((levy_slice){{ (void *)({}), (int64_t)({}) }})",
                data, len
            );
        }
        let cname = self.c_type(ty);
        let tmp = self.tmp_name("slc");
        pre.push(Self::line(depth, &format!("{} {} = {{0}};", cname, tmp)));
        pre.push(Self::line(
            depth,
            &format!(
                "levy_write_cptr((unsigned char *)&{} + 0, (void *)({}));",
                tmp, data
            ),
        ));
        pre.push(Self::line(
            depth,
            &format!(
                "levy_write_i64((unsigned char *)&{} + 8, (int64_t)({}));",
                tmp, len
            ),
        ));
        tmp
    }

    fn c_const_i128(&self, v: i128, ty: IrType) -> String {
        let ct = self.c_type(ty);
        if ty.is_signed() {
            if v < 0 {
                let mag = (-v) as u128;
                if ty == IrType::I64 && v == i64::MIN as i128 {
                    return format!("(({})INT64_MIN)", ct);
                }
                if ty == IrType::Isize && v == i64::MIN as i128 {
                    return format!("(({})INTPTR_MIN)", ct);
                }
                if ty == IrType::I32 && v == i32::MIN as i128 {
                    return format!("(({})INT32_MIN)", ct);
                }
                if ty == IrType::I16 && v == i16::MIN as i128 {
                    return format!("(({})INT16_MIN)", ct);
                }
                if ty == IrType::I8 && v == i8::MIN as i128 {
                    return format!("(({})INT8_MIN)", ct);
                }
                format!("(({})(-INT64_C({})))", ct, mag)
            } else {
                format!("(({})INT64_C({}))", ct, v)
            }
        } else {
            format!("(({})UINT64_C({}))", ct, v)
        }
    }

    fn pat_cond(&self, pat: &IrPattern, base: &str, ty: IrType, off: u64) -> String {
        let ptr = format!("((const unsigned char *)&{base} + {off})");
        match pat {
            IrPattern::Wildcard => "true".to_string(),
            IrPattern::Bool(b) => format!(
                "(levy_read_bool({ptr}) == {})",
                if *b { "true" } else { "false" }
            ),
            IrPattern::IntRange { start, end, inclusive } => {
                let suf = if ty.is_int() { type_suffix(ty).to_string() } else { "i64".to_string() };
                let val = format!("levy_read_{suf}({ptr})");
                let cs = self.c_const_i128(*start, if ty.is_int() { ty } else { IrType::I64 });
                match end {
                    None => format!("({val} == {cs})"),
                    Some(e) => {
                        let ce = self.c_const_i128(*e, if ty.is_int() { ty } else { IrType::I64 });
                        let op = if *inclusive { "<=" } else { "<" };
                        format!("(({val} >= {cs}) && ({val} {op} {ce}))")
                    }
                }
            }
            IrPattern::Str(id) => {
                let len = self.prog.strings.get(*id).map(|s| s.len()).unwrap_or(0);
                format!(
                    "levy_slice_eq(levy_read_slice({ptr}), ((levy_slice){{ (void *)levy_str_{id}, {len} }}))"
                )
            }
            IrPattern::Bind { inner, .. } => match inner {
                Some(p) => self.pat_cond(p, base, ty, off),
                None => "true".to_string(),
            },
            IrPattern::Tuple(ps) => {
                let fields: Vec<levy_ir::IrField> = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::Tuple { fields }) => fields.clone(),
                        Some(IrAggKind::Struct { fields, .. }) => fields.clone(),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                let mut parts = Vec::new();
                for (i, p) in ps.iter().enumerate() {
                    if let Some(f) = fields.get(i) {
                        parts.push(self.pat_cond(p, base, f.ty, off + f.offset));
                    } else {
                        parts.push("false".to_string());
                    }
                }
                if parts.is_empty() { "true".to_string() } else { format!("({})", parts.join(" && ")) }
            }
            IrPattern::Enum { variant, fields } => {
                let (tag_size, vfields) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::Enum { tag_size, variants, .. }) => {
                            let vf = variants.get(*variant as usize).map(|v| v.fields.clone()).unwrap_or_default();
                            (*tag_size, vf)
                        }
                        _ => (1, Vec::new()),
                    },
                    _ => (1, Vec::new()),
                };
                let read = if tag_size == 1 { "levy_read_u8" } else { "levy_read_u16" };
                let mut parts = vec![format!("((unsigned int){read}({ptr}) == {variant}u)")];
                for (i, p) in fields.iter().enumerate() {
                    if let Some(f) = vfields.get(i) {
                        parts.push(self.pat_cond(p, base, f.ty, off + f.offset));
                    } else {
                        parts.push("false".to_string());
                    }
                }
                format!("({})", parts.join(" && "))
            }
            IrPattern::Or(ps) => {
                let parts: Vec<String> = ps.iter().map(|p| self.pat_cond(p, base, ty, off)).collect();
                format!("({})", parts.join(" || "))
            }
        }
    }

    fn emit_pattern_binds(
        &mut self,
        pat: &IrPattern,
        base: &str,
        ty: IrType,
        off: u64,
        depth: usize,
        pre: &mut Vec<String>,
    ) {
        match pat {
            IrPattern::Bind { local, inner } => {
                let lty = self.local_type(*local);
                let name = self.local_c_name(*local);
                if lty != IrType::Unit && lty != IrType::Never {
                    let cty = self.c_type(lty);
                    pre.push(Self::line(depth, &format!("{cty} {name};")));
                    pre.push(Self::line(
                        depth,
                        &format!("memcpy(&{name}, (const unsigned char *)&{base} + {off}, sizeof {name});"),
                    ));
                    pre.push(Self::line(depth, &format!("(void){name};")));
                }
                if let Some(p) = inner {
                    self.emit_pattern_binds(p, base, ty, off, depth, pre);
                }
            }
            IrPattern::Tuple(ps) => {
                let fields: Vec<levy_ir::IrField> = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::Tuple { fields }) => fields.clone(),
                        Some(IrAggKind::Struct { fields, .. }) => fields.clone(),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                for (i, p) in ps.iter().enumerate() {
                    if let Some(f) = fields.get(i) {
                        self.emit_pattern_binds(p, base, f.ty, off + f.offset, depth, pre);
                    }
                }
            }
            IrPattern::Enum { variant, fields } => {
                let vfields: Vec<levy_ir::IrField> = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::Enum { variants, .. }) => {
                            variants.get(*variant as usize).map(|v| v.fields.clone()).unwrap_or_default()
                        }
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                for (i, p) in fields.iter().enumerate() {
                    if let Some(f) = vfields.get(i) {
                        self.emit_pattern_binds(p, base, f.ty, off + f.offset, depth, pre);
                    }
                }
            }
            IrPattern::Or(ps) => {
                if let Some(p) = ps.first() {
                    self.emit_pattern_binds(p, base, ty, off, depth, pre);
                }
            }
            _ => {}
        }
    }

    fn emit_aggregate_literal(
        &mut self,
        agg_id: u32,
        variant: Option<u32>,
        fields: &[IrExpr],
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let kind = self.prog.aggregates.get(agg_id as usize).map(|a| a.kind.clone());
        let cname = self
            .prog
            .aggregates
            .get(agg_id as usize)
            .map(|a| a.c_name.clone())
            .unwrap_or_else(|| "levy_aggregate".to_string());
        let tmp = self.tmp_name("agg");
        pre.push(Self::line(depth, &format!("{cname} {tmp} = {{0}};")));
        let mut field_meta: Vec<levy_ir::IrField> = Vec::new();
        let mut offsets: Vec<Option<u64>> = Vec::new();
        match &kind {
            Some(IrAggKind::Struct { fields, .. }) | Some(IrAggKind::Tuple { fields }) => {
                field_meta = fields.clone();
                offsets = fields.iter().map(|f| Some(f.offset)).collect();
            }
            Some(IrAggKind::Enum { variants, .. }) => {
                let vf = variant
                    .and_then(|v| variants.get(v as usize))
                    .map(|v| v.fields.clone())
                    .unwrap_or_default();
                field_meta = vf.clone();
                offsets = vf.iter().map(|f| Some(f.offset)).collect();
            }
            Some(IrAggKind::Array { elem_size, .. }) => {
                offsets = (0..fields.len())
                    .map(|i| Some(i as u64 * *elem_size))
                    .collect();
            }
            Some(IrAggKind::Bounded { elem_size, len_size, .. }) => {
                pre.push(Self::line(
                    depth,
                    self.len_write_stmt(*len_size, &format!("(unsigned char *)&{tmp}"), &fields.len().to_string(), "").trim_end(),
                ));
                offsets = (0..fields.len())
                    .map(|i| Some(*len_size + i as u64 * *elem_size))
                    .collect();
            }
            Some(IrAggKind::Slice { .. }) | None => {}
        }
        if let (Some(v), Some(IrAggKind::Enum { tag_size, .. })) = (variant, &kind) {
            if *tag_size == 1 {
                pre.push(Self::line(
                    depth,
                    &format!("levy_write_u8((unsigned char *)&{tmp}, (uint8_t){v});"),
                ));
            } else {
                pre.push(Self::line(
                    depth,
                    &format!("levy_write_u16((unsigned char *)&{tmp}, (uint16_t){v});"),
                ));
            }
        }
        for (i, fexpr) in fields.iter().enumerate() {
            let fv = self.emit_expr(fexpr, depth);
            pre.extend(fv.pre);
            if fv.ty == IrType::Unit || fv.ty == IrType::Never {
                if !fv.code.is_empty() {
                    pre.push(Self::line(depth, &format!("(void)({});", fv.code)));
                }
                continue;
            }
            let off = match &kind {
                Some(IrAggKind::Struct { .. }) | Some(IrAggKind::Tuple { .. }) => field_meta
                    .get(i)
                    .map(|f| f.offset)
                    .or_else(|| offsets.get(i).copied().flatten()),
                _ => offsets.get(i).copied().flatten(),
            };
            let vtmp = self.tmp_name("fv");
            let vcty = self.c_type(fv.ty);
            pre.push(Self::line(depth, &format!("{vcty} {vtmp} = {};", fv.code)));
            if let Some(off) = off {
                pre.push(Self::line(
                    depth,
                    &format!("memcpy((unsigned char *)&{tmp} + {}, &{vtmp}, sizeof {vtmp});", off),
                ));
            }
            pre.push(Self::line(depth, &format!("(void){vtmp};")));
        }
        tmp
    }

    fn emit_array_repeat(
        &mut self,
        agg_id: u32,
        value: &IrExpr,
        count: u64,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let kind = self.prog.aggregates.get(agg_id as usize).map(|a| a.kind.clone());
        let cname = self
            .prog
            .aggregates
            .get(agg_id as usize)
            .map(|a| a.c_name.clone())
            .unwrap_or_else(|| "levy_aggregate".to_string());
        let tmp = self.tmp_name("arrrep");
        pre.push(Self::line(depth, &format!("{cname} {tmp} = {{0}};")));
        let (elem_size, base_off) = match &kind {
            Some(IrAggKind::Array { elem_size, .. }) => (*elem_size, 0u64),
            Some(IrAggKind::Bounded { elem_size, len_size, .. }) => {
                pre.push(Self::line(
                    depth,
                    self.len_write_stmt(*len_size, &format!("(unsigned char *)&{tmp}"), &count.to_string(), "").trim_end(),
                ));
                (*elem_size, *len_size)
            }
            _ => (0, 0),
        };
        if elem_size == 0 {
            return tmp;
        }
        let vv = self.emit_expr(value, depth);
        pre.extend(vv.pre);
        if vv.ty == IrType::Unit || vv.ty == IrType::Never {
            if !vv.code.is_empty() {
                pre.push(Self::line(depth, &format!("(void)({});", vv.code)));
            }
            return tmp;
        }
        let vtmp = self.tmp_name("rv");
        let vcty = self.c_type(vv.ty);
        pre.push(Self::line(depth, &format!("{vcty} {vtmp} = {};", vv.code)));
        if count > 0 {
            pre.push(Self::line(
                depth,
                &format!("for (size_t levy_i = 0; levy_i < (size_t){}u; levy_i++) {{", count),
            ));
            pre.push(Self::line(
                depth + 1,
                &format!(
                    "memcpy((unsigned char *)&{tmp} + {base_off} + levy_i * (size_t){elem_size}u, &{vtmp}, sizeof {vtmp});"
                ),
            ));
            pre.push(Self::line(depth, "}"));
        }
        pre.push(Self::line(depth, &format!("(void){vtmp};")));
        tmp
    }

    fn emit_match(
        &mut self,
        scrut: &IrExpr,
        arms: &[levy_ir::IrArm],
        ty: IrType,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let sv = self.emit_expr(scrut, depth);
        pre.extend(sv.pre);
        let scty = self.c_type(scrut.ty);
        let sname = self.tmp_name("scrut");
        pre.push(Self::line(depth, &format!("{scty} {sname} = {};", sv.code)));
        pre.push(Self::line(depth, &format!("(void){sname};")));
        let has_result = ty != IrType::Unit && ty != IrType::Never;
        let res = if has_result {
            let r = self.tmp_name("match");
            let rty = self.c_type(ty);
            pre.push(Self::line(
                depth,
                &format!("{rty} {r} = {};", self.zero_value(ty)),
            ));
            Some(r)
        } else {
            None
        };
        let matched = self.tmp_name("matched");
        pre.push(Self::line(depth, &format!("bool {matched} = false;")));
        for arm in arms {
            let cond = self.pat_cond(&arm.pat, &sname, scrut.ty, 0);
            pre.push(Self::line(
                depth,
                &format!("if (!{matched} && ({cond})) {{"),
            ));
            self.emit_pattern_binds(&arm.pat, &sname, scrut.ty, 0, depth + 1, pre);
            let mut guard_name: Option<String> = None;
            if let Some(g) = &arm.guard {
                let gv = self.emit_expr(g, depth + 1);
                pre.extend(gv.pre);
                let gtmp = self.tmp_name("guard");
                pre.push(Self::line(
                    depth + 1,
                    &format!("bool {gtmp} = ({});", gv.code),
                ));
                guard_name = Some(gtmp);
            }
            if let Some(g) = &guard_name {
                pre.push(Self::line(depth + 1, &format!("if ({g}) {{")));
            } else {
                pre.push(Self::line(depth + 1, "{"));
            }
            let body_depth = depth + 2;
            let bv = self.emit_expr(&arm.body, body_depth);
            pre.extend(bv.pre);
            if let Some(r) = &res {
                if arm.body.ty != IrType::Unit && arm.body.ty != IrType::Never {
                    let btmp = self.tmp_name("mv");
                    let bcty = self.c_type(arm.body.ty);
                    pre.push(Self::line(
                        body_depth,
                        &format!("{bcty} {btmp} = {};", bv.code),
                    ));
                    let conv = self.convert_code(ty, arm.body.ty, &btmp);
                    pre.push(Self::line(body_depth, &format!("{r} = {conv};")));
                } else if !bv.code.is_empty() {
                    pre.push(Self::line(body_depth, &format!("(void)({});", bv.code)));
                }
            } else if !bv.code.is_empty() {
                pre.push(Self::line(body_depth, &format!("(void)({});", bv.code)));
            }
            pre.push(Self::line(body_depth, &format!("{matched} = true;")));
            pre.push(Self::line(depth + 1, "}"));
            pre.push(Self::line(depth, "}"));
        }
        pre.push(Self::line(depth, &format!("(void){matched};")));
        res.unwrap_or_default()
    }

    fn emit_prototype(&mut self, f: &IrFunction) {
        let ret = self.c_type(f.ret);
        let params = self.param_list(f);
        self.out.push_str(&format!("{} {}({});\n", ret, f.c_name, params));
    }

    fn param_list(&self, f: &IrFunction) -> String {
        let mut parts = vec!["levy_ctx *ctx".to_string()];
        for p in &f.params {
            let name = self.local_c_name(p.local);
            parts.push(format!("{} {}", self.c_type(p.ty), name));
        }
        if f.params.is_empty() {
            parts.push("void".to_string());
        }
        let _ = parts;
        // `ctx` is always present; avoid emitting `void` alongside it.
        let mut out = vec!["levy_ctx *ctx".to_string()];
        for p in &f.params {
            out.push(format!("{} {}", self.c_type(p.ty), self.local_c_name(p.local)));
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

    fn c_type(&self, t: IrType) -> String {
        match t {
            IrType::Agg(i) => self
                .prog
                .aggregates
                .get(i as usize)
                .map(|a| a.c_name.clone())
                .unwrap_or_else(|| "levy_aggregate".to_string()),
            _ => c_type(t).to_string(),
        }
    }

    fn convert_code(&self, ty: IrType, from: IrType, code: &str) -> String {
        if ty == IrType::Unit || ty == IrType::Never {
            format!("(void)({})", code)
        } else if matches!(ty, IrType::Agg(_)) || matches!(from, IrType::Agg(_)) || ty == from {
            code.to_string()
        } else {
            format!("({})({})", self.c_type(ty), code)
        }
    }

    fn zero_value(&self, t: IrType) -> String {
        match t {
            IrType::Unit | IrType::Never => "(void)0".to_string(),
            IrType::Bool => "false".to_string(),
            IrType::I8 | IrType::I16 | IrType::I32 | IrType::I64 | IrType::Isize => "0".to_string(),
            IrType::U8 | IrType::U16 | IrType::U32 | IrType::U64 | IrType::Usize => "0".to_string(),
            IrType::F32 | IrType::F64 => "0.0".to_string(),
            IrType::CPtr => "NULL".to_string(),
            IrType::SliceU8 => "((levy_slice){ NULL, 0 })".to_string(),
            IrType::Agg(i) => {
                let name = self.c_type(IrType::Agg(i));
                format!("(({}){{0}})", name)
            }
        }
    }

    fn packed_helpers(&self) -> String {
        let mut s = String::new();
        s.push_str("static inline uint8_t levy_load8(const void *p) { uint8_t v; memcpy(&v, p, 1); return v; }\n");
        s.push_str("static inline void levy_store8(void *p, uint8_t v) { memcpy(p, &v, 1); }\n");
        for (suf, ty) in [
            ("bool", "bool"),
            ("i8", "int8_t"),
            ("i16", "int16_t"),
            ("i32", "int32_t"),
            ("i64", "int64_t"),
            ("isize", "intptr_t"),
            ("u8", "uint8_t"),
            ("u16", "uint16_t"),
            ("u32", "uint32_t"),
            ("u64", "uint64_t"),
            ("usize", "uintptr_t"),
            ("f32", "float"),
            ("f64", "double"),
            ("cptr", "void *"),
            ("slice", "levy_slice"),
        ] {
            s.push_str(&format!(
                "static inline {ty} levy_read_{suf}(const unsigned char *p) {{ {ty} v; memcpy(&v, p, sizeof v); return v; }}\n"
            ));
            s.push_str(&format!(
                "static inline void levy_write_{suf}(unsigned char *p, {ty} v) {{ memcpy(p, &v, sizeof v); }}\n"
            ));
        }
        s.push('\n');
        s
    }

    fn agg_field(&self, agg: u32, idx: usize) -> Option<&levy_ir::IrField> {
        match &self.prog.aggregates.get(agg as usize)?.kind {
            IrAggKind::Struct { fields, .. } => fields.get(idx),
            IrAggKind::Tuple { fields } => fields.get(idx),
            IrAggKind::Enum { .. }
            | IrAggKind::Array { .. }
            | IrAggKind::Bounded { .. }
            | IrAggKind::Slice { .. } => None,
        }
    }

    fn agg_order(&self) -> Vec<u32> {
        fn deps(ty: IrType, out: &mut Vec<u32>) {
            if let IrType::Agg(j) = ty {
                out.push(j);
            }
        }
        fn visit(
            id: u32,
            prog: &IrProgram,
            seen: &mut Vec<u32>,
            visiting: &mut Vec<u32>,
            order: &mut Vec<u32>,
        ) {
            if seen.contains(&id) || visiting.contains(&id) {
                return;
            }
            visiting.push(id);
            if let Some(agg) = prog.aggregates.get(id as usize) {
                let mut ds = Vec::new();
                match &agg.kind {
                    IrAggKind::Struct { fields, .. } | IrAggKind::Tuple { fields } => {
                        for f in fields {
                            deps(f.ty, &mut ds);
                        }
                    }
                    IrAggKind::Enum { variants, .. } => {
                        for v in variants {
                            for f in &v.fields {
                                deps(f.ty, &mut ds);
                            }
                        }
                    }
                    IrAggKind::Array { elem, .. }
                    | IrAggKind::Bounded { elem, .. }
                    | IrAggKind::Slice { elem, .. } => {
                        deps(*elem, &mut ds);
                    }
                }
                for d in ds {
                    visit(d, prog, seen, visiting, order);
                }
            }
            visiting.pop();
            seen.push(id);
            order.push(id);
        }
        let mut order = Vec::new();
        let mut seen = Vec::new();
        let mut visiting = Vec::new();
        for i in 0..self.prog.aggregates.len() as u32 {
            visit(i, self.prog, &mut seen, &mut visiting, &mut order);
        }
        order
    }

    fn fmt_value_stmts(
        &self,
        dst: &str,
        cap: &str,
        pos: &str,
        ty: IrType,
        base: &str,
        off: u64,
        out: &mut String,
        indent: &str,
    ) {
        let ptr = format!("((const unsigned char *){base} + {off})");
        match ty {
            IrType::Unit | IrType::Never => {
                out.push_str(&format!(
                    "{indent}{pos} = levy_buf_append_lit({dst}, {cap}, {pos}, \"()\");\n"
                ));
            }
            IrType::Bool => {
                out.push_str(&format!(
                    "{indent}{pos} = levy_buf_append_bool({dst}, {cap}, {pos}, levy_read_bool({ptr}));\n"
                ));
            }
            IrType::F32 => {
                out.push_str(&format!(
                    "{indent}{pos} = levy_buf_append_f32({dst}, {cap}, {pos}, levy_read_f32({ptr}));\n"
                ));
            }
            IrType::F64 => {
                out.push_str(&format!(
                    "{indent}{pos} = levy_buf_append_f64({dst}, {cap}, {pos}, levy_read_f64({ptr}));\n"
                ));
            }
            IrType::SliceU8 => {
                out.push_str(&format!(
                    "{indent}{pos} = levy_buf_append_slice({dst}, {cap}, {pos}, levy_read_slice({ptr}));\n"
                ));
            }
            IrType::CPtr => {
                out.push_str(&format!(
                    "{indent}{pos} = levy_buf_append_lit({dst}, {cap}, {pos}, \"<ptr>\");\n"
                ));
            }
            t if t.is_signed() || t.is_unsigned() => {
                let suf = type_suffix(t);
                if t.is_signed() {
                    out.push_str(&format!(
                        "{indent}{pos} = levy_buf_append_i64({dst}, {cap}, {pos}, (int64_t)levy_read_{suf}({ptr}));\n"
                    ));
                } else {
                    out.push_str(&format!(
                        "{indent}{pos} = levy_buf_append_u64({dst}, {cap}, {pos}, (uint64_t)levy_read_{suf}({ptr}));\n"
                    ));
                }
            }
            IrType::Agg(j) => {
                let cname = self.c_type(ty);
                let tmp = format!("levy_fv_{}_{}", j, off);
                out.push_str(&format!(
                    "{indent}{cname} {tmp};\n{indent}memcpy(&{tmp}, {ptr}, sizeof {tmp});\n{indent}{pos} = levy_fmt_agg_{j}({dst}, {cap}, {pos}, &{tmp});\n"
                ));
            }
            _ => {}
        }
    }

    fn aggregate_helpers(&self) -> String {
        if self.prog.aggregates.is_empty() {
            return String::new();
        }
        let mut s = String::new();
        // Forward typedefs so field/helper declarations can reference each other.
        for agg in &self.prog.aggregates {
            s.push_str(&format!(
                "typedef struct {name} {name};\n",
                name = agg.c_name
            ));
        }
        // Definitions in dependency order.
        for id in self.agg_order() {
            let agg = &self.prog.aggregates[id as usize];
            match &agg.kind {
                IrAggKind::Struct { is_extern, fields, .. } if *is_extern => {
                    s.push_str(&format!("struct {} {{\n", agg.c_name));
                    let mut emitted = 0;
                    for (i, f) in fields.iter().enumerate() {
                        if f.ty == IrType::Unit {
                            continue;
                        }
                        let cname = self.c_type(f.ty);
                        let fname = format!("f_{}_{}", i, levy_ir::sanitize(&f.name));
                        s.push_str(&format!("    {} {};\n", cname, fname));
                        emitted += 1;
                    }
                    if emitted == 0 {
                        s.push_str("    unsigned char _empty;\n");
                    }
                    s.push_str("};\n");
                    for (i, f) in fields.iter().enumerate() {
                        if f.ty == IrType::Unit {
                            continue;
                        }
                        let fname = format!("f_{}_{}", i, levy_ir::sanitize(&f.name));
                        s.push_str(&format!(
                            "_Static_assert(offsetof({}, {}) == {}, \"extern struct field offset mismatch: {}\");\n",
                            agg.c_name, fname, f.offset, f.name
                        ));
                    }
                }
                _ => {
                    s.push_str(&format!(
                        "struct {} {{ unsigned char _b[{}]; }};\n",
                        agg.c_name, agg.size
                    ));
                }
            }
            s.push_str(&format!(
                "_Static_assert(sizeof({}) == {}, \"aggregate layout mismatch for {}\");\n",
                agg.c_name, agg.size, agg.c_name
            ));
        }
        // Field accessors.
        for agg in &self.prog.aggregates {
            match &agg.kind {
                IrAggKind::Struct { fields, .. } | IrAggKind::Tuple { fields } => {
                    for f in fields {
                        if f.ty == IrType::Unit || f.ty == IrType::Never {
                            continue;
                        }
                        let cty = self.c_type(f.ty);
                        let safe = levy_ir::sanitize(&f.name);
                        s.push_str(&format!(
                            "static inline {} {}_get_{}(const {} *p) {{\n    {} v; memcpy(&v, (const unsigned char *)p + {}, sizeof v); return v;\n}}\n",
                            cty, agg.c_name, safe, agg.c_name, cty, f.offset
                        ));
                        s.push_str(&format!(
                            "static inline void {}_set_{}({} *p, {} v) {{\n    memcpy((unsigned char *)p + {}, &v, sizeof v);\n}}\n",
                            agg.c_name, safe, agg.c_name, cty, f.offset
                        ));
                    }
                }
                IrAggKind::Enum { variants, .. } => {
                    for (vi, v) in variants.iter().enumerate() {
                        for f in &v.fields {
                            if f.ty == IrType::Unit || f.ty == IrType::Never {
                                continue;
                            }
                            let cty = self.c_type(f.ty);
                            let safe = levy_ir::sanitize(&f.name);
                            s.push_str(&format!(
                                "static inline {} {}_v{}_get_{}(const {} *p) {{\n    {} v; memcpy(&v, (const unsigned char *)p + {}, sizeof v); return v;\n}}\n",
                                cty, agg.c_name, vi, safe, agg.c_name, cty, f.offset
                            ));
                            s.push_str(&format!(
                                "static inline void {}_v{}_set_{}({} *p, {} v) {{\n    memcpy((unsigned char *)p + {}, &v, sizeof v);\n}}\n",
                                agg.c_name, vi, safe, agg.c_name, cty, f.offset
                            ));
                        }
                    }
                }
                IrAggKind::Array { .. } | IrAggKind::Bounded { .. } | IrAggKind::Slice { .. } => {}
            }
        }
        s.push('\n');
        // Equality helper prototypes and definitions.
        for (i, agg) in self.prog.aggregates.iter().enumerate() {
            s.push_str(&format!(
                "static inline bool levy_eq_agg_{}({} a, {} b);\n",
                i, agg.c_name, agg.c_name
            ));
        }
        for (i, agg) in self.prog.aggregates.iter().enumerate() {
            s.push_str(&format!(
                "static inline bool levy_eq_agg_{}({} a, {} b) {{\n    (void)a; (void)b;\n",
                i, agg.c_name, agg.c_name
            ));
            match &agg.kind {
                IrAggKind::Struct { fields, .. } | IrAggKind::Tuple { fields } => {
                    for (fi, f) in fields.iter().enumerate() {
                        self.emit_eq_field(&mut s, f.ty, f.offset, fi, "    ");
                    }
                    s.push_str("    return true;\n}\n");
                }
                IrAggKind::Enum { tag_size, variants, .. } => {
                    let tag_ty = if *tag_size == 1 { "uint8_t" } else { "uint16_t" };
                    let read = if *tag_size == 1 { "levy_read_u8" } else { "levy_read_u16" };
                    s.push_str(&format!(
                        "    {tag_ty} ta = {read}((const unsigned char *)&a);\n    {tag_ty} tb = {read}((const unsigned char *)&b);\n    if (ta != tb) return false;\n    switch (ta) {{\n"
                    ));
                    for (vi, v) in variants.iter().enumerate() {
                        s.push_str(&format!("        case {}: {{\n", vi));
                        for (fi, f) in v.fields.iter().enumerate() {
                            self.emit_eq_field(&mut s, f.ty, f.offset, fi, "            ");
                        }
                        s.push_str("            return true;\n        }\n");
                    }
                    s.push_str("        default: return false;\n    }\n}\n");
                }
                IrAggKind::Array { elem, elem_size, len } => {
                    if !matches!(elem, IrType::Unit | IrType::Never) && *len > 0 {
                        s.push_str(&format!("    for (size_t levy_i = 0; levy_i < (size_t){}u; levy_i++) {{\n", len));
                        let pa = format!("(const unsigned char *)&a + levy_i * (size_t){}u", elem_size);
                        let pb = format!("(const unsigned char *)&b + levy_i * (size_t){}u", elem_size);
                        self.emit_eq_ptr(&mut s, *elem, &pa, &pb, "arr", "        ");
                        s.push_str("    }\n");
                    }
                    s.push_str("    return true;\n}\n");
                }
                IrAggKind::Bounded { elem, elem_size, len_size, .. } => {
                    s.push_str(&format!("    uint64_t la = {};\n    uint64_t lb = {};\n", self.read_len_expr(*len_size, "(const unsigned char *)&a"), self.read_len_expr(*len_size, "(const unsigned char *)&b")));
                    s.push_str("    if (la != lb) return false;\n");
                    if !matches!(elem, IrType::Unit | IrType::Never) {
                        s.push_str("    for (size_t levy_i = 0; levy_i < (size_t)la; levy_i++) {\n");
                        let pa = format!("(const unsigned char *)&a + {} + levy_i * (size_t){}u", len_size, elem_size);
                        let pb = format!("(const unsigned char *)&b + {} + levy_i * (size_t){}u", len_size, elem_size);
                        self.emit_eq_ptr(&mut s, *elem, &pa, &pb, "bnd", "        ");
                        s.push_str("    }\n");
                    }
                    s.push_str("    return true;\n}\n");
                }
                IrAggKind::Slice { elem, elem_size, .. } => {
                    s.push_str("    int64_t la = levy_read_i64((const unsigned char *)&a + 8);\n    int64_t lb = levy_read_i64((const unsigned char *)&b + 8);\n");
                    s.push_str("    if (la != lb) return false;\n");
                    if !matches!(elem, IrType::Unit | IrType::Never) {
                        s.push_str("    if (la <= 0) return true;\n");
                        s.push_str("    const unsigned char *da = (const unsigned char *)levy_read_cptr((const unsigned char *)&a + 0);\n");
                        s.push_str("    const unsigned char *db = (const unsigned char *)levy_read_cptr((const unsigned char *)&b + 0);\n");
                        s.push_str("    for (int64_t levy_i = 0; levy_i < la; levy_i++) {\n");
                        let pa = format!("da + (size_t)levy_i * (size_t){}u", elem_size);
                        let pb = format!("db + (size_t)levy_i * (size_t){}u", elem_size);
                        self.emit_eq_ptr(&mut s, *elem, &pa, &pb, "sl", "        ");
                        s.push_str("    }\n");
                    }
                    s.push_str("    return true;\n}\n");
                }
            }
        }
        s.push('\n');
        // Formatting helper prototypes and definitions.
        for (i, agg) in self.prog.aggregates.iter().enumerate() {
            s.push_str(&format!(
                "static inline int levy_fmt_agg_{}(char *dst, size_t cap, int pos, const {} *v);\n",
                i, agg.c_name
            ));
        }
        for (i, agg) in self.prog.aggregates.iter().enumerate() {
            s.push_str(&format!(
                "static inline int levy_fmt_agg_{}(char *dst, size_t cap, int pos, const {} *v) {{\n    (void)v;\n",
                i, agg.c_name
            ));
            match &agg.kind {
                IrAggKind::Struct { name, fields, .. } => {
                    if fields.is_empty() {
                        s.push_str(&format!(
                            "    pos = levy_buf_append_lit(dst, cap, pos, \"{}\");\n",
                            escape_c_string(name)
                        ));
                    } else {
                        s.push_str(&format!(
                            "    pos = levy_buf_append_lit(dst, cap, pos, \"{} \");\n",
                            escape_c_string(name)
                        ));
                        s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \"{ \");\n");
                        for (fi, f) in fields.iter().enumerate() {
                            if fi > 0 {
                                s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \", \");\n");
                            }
                            s.push_str(&format!(
                                "    pos = levy_buf_append_lit(dst, cap, pos, \"{}: \");\n",
                                escape_c_string(&f.name)
                            ));
                            self.fmt_value_stmts("dst", "cap", "pos", f.ty, "v", f.offset, &mut s, "    ");
                        }
                        s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \" }\");\n");
                    }
                    s.push_str("    return pos;\n}\n");
                }
                IrAggKind::Tuple { fields } => {
                    s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \"(\");\n");
                    for (fi, f) in fields.iter().enumerate() {
                        if fi > 0 {
                            s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \", \");\n");
                        }
                        self.fmt_value_stmts("dst", "cap", "pos", f.ty, "v", f.offset, &mut s, "    ");
                    }
                    if fields.len() == 1 {
                        s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \",\");\n");
                    }
                    s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \")\");\n");
                    s.push_str("    return pos;\n}\n");
                }
                IrAggKind::Enum { tag_size, variants, .. } => {
                    let read = if *tag_size == 1 { "levy_read_u8" } else { "levy_read_u16" };
                    s.push_str(&format!(
                        "    unsigned int tag = (unsigned int){}((const unsigned char *)v);\n    switch (tag) {{\n",
                        read
                    ));
                    for (vi, v) in variants.iter().enumerate() {
                        s.push_str(&format!("        case {}: {{\n", vi));
                        match &v.fields {
                            fields if fields.is_empty() => {
                                s.push_str(&format!(
                                    "            pos = levy_buf_append_lit(dst, cap, pos, \"{}\");\n",
                                    escape_c_string(&v.name)
                                ));
                            }
                            fields => {
                                // Distinguish tuple vs struct variant by field names: tuple fields are "0","1",...
                                let tuple_like = fields.iter().enumerate().all(|(k, f)| f.name == k.to_string());
                                if tuple_like {
                                    s.push_str(&format!(
                                        "            pos = levy_buf_append_lit(dst, cap, pos, \"{}(\");\n",
                                        escape_c_string(&v.name)
                                    ));
                                    for (fi, f) in fields.iter().enumerate() {
                                        if fi > 0 {
                                            s.push_str("            pos = levy_buf_append_lit(dst, cap, pos, \", \");\n");
                                        }
                                        self.fmt_value_stmts("dst", "cap", "pos", f.ty, "v", f.offset, &mut s, "            ");
                                    }
                                    s.push_str("            pos = levy_buf_append_lit(dst, cap, pos, \")\");\n");
                                } else {
                                    s.push_str(&format!(
                                        "            pos = levy_buf_append_lit(dst, cap, pos, \"{} {{ \");\n",
                                        escape_c_string(&v.name)
                                    ));
                                    for (fi, f) in fields.iter().enumerate() {
                                        if fi > 0 {
                                            s.push_str("            pos = levy_buf_append_lit(dst, cap, pos, \", \");\n");
                                        }
                                        s.push_str(&format!(
                                            "            pos = levy_buf_append_lit(dst, cap, pos, \"{}: \");\n",
                                            escape_c_string(&f.name)
                                        ));
                                        self.fmt_value_stmts("dst", "cap", "pos", f.ty, "v", f.offset, &mut s, "            ");
                                    }
                                    s.push_str("            pos = levy_buf_append_lit(dst, cap, pos, \" }\");\n");
                                }
                            }
                        }
                        s.push_str("            return pos;\n        }\n");
                    }
                    s.push_str("        default: return levy_buf_append_lit(dst, cap, pos, \"<invalid>\");\n    }\n}\n");
                }
                IrAggKind::Array { elem, elem_size, len } => {
                    self.emit_fmt_array_like(&mut s, elem, *elem_size, &format!("(size_t){}u", len), "(const unsigned char *)v", 0);
                }
                IrAggKind::Bounded { elem, elem_size, len_size, .. } => {
                    s.push_str(&format!("    uint64_t levy_len = {};\n", self.read_len_expr(*len_size, "(const unsigned char *)v")));
                    self.emit_fmt_array_like(&mut s, elem, *elem_size, "levy_len", "(const unsigned char *)v", *len_size);
                }
                IrAggKind::Slice { elem, elem_size, .. } => {
                    s.push_str("    int64_t levy_len = levy_read_i64((const unsigned char *)v + 8);\n");
                    s.push_str("    const unsigned char *levy_data = (const unsigned char *)levy_read_cptr((const unsigned char *)v + 0);\n");
                    let _ = elem_size;
                    s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \"[\");\n");
                    if matches!(elem, IrType::Unit | IrType::Never) {
                        s.push_str("    for (int64_t levy_i = 0; levy_i < levy_len; levy_i++) {\n        if (levy_i > 0) pos = levy_buf_append_lit(dst, cap, pos, \", \");\n        pos = levy_buf_append_lit(dst, cap, pos, \"()\");\n    }\n");
                    } else {
                        let cty = self.c_type(*elem);
                        s.push_str("    for (int64_t levy_i = 0; levy_i < levy_len; levy_i++) {\n        if (levy_i > 0) pos = levy_buf_append_lit(dst, cap, pos, \", \");\n");
                        s.push_str(&format!("        {cty} levy_el;\n        memcpy(&levy_el, levy_data + (size_t)levy_i * (size_t){}u, sizeof levy_el);\n", elem_size));
                        self.fmt_value_stmts("dst", "cap", "pos", *elem, "&levy_el", 0, &mut s, "        ");
                        s.push_str("    }\n");
                    }
                    s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \"]\");\n    return pos;\n}\n");
                }
            }
        }
        s.push('\n');
        s
    }

    fn emit_fmt_array_like(
        &self,
        s: &mut String,
        elem: &IrType,
        elem_size: u64,
        len_expr: &str,
        base: &str,
        base_off: u64,
    ) {
        let elem = *elem;
        s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \"[\");\n");
        if matches!(elem, IrType::Unit | IrType::Never) {
            s.push_str(&format!("    for (size_t levy_i = 0; levy_i < (size_t)({}); levy_i++) {{\n        if (levy_i > 0) pos = levy_buf_append_lit(dst, cap, pos, \", \");\n        pos = levy_buf_append_lit(dst, cap, pos, \"()\");\n    }}\n", len_expr));
        } else {
            let cty = self.c_type(elem);
            let ptr_base = if base_off == 0 {
                base.to_string()
            } else {
                format!("({base} + {base_off})")
            };
            s.push_str(&format!("    for (size_t levy_i = 0; levy_i < (size_t)({}); levy_i++) {{\n        if (levy_i > 0) pos = levy_buf_append_lit(dst, cap, pos, \", \");\n", len_expr));
            s.push_str(&format!("        {cty} levy_el;\n        memcpy(&levy_el, {ptr_base} + levy_i * (size_t){}u, sizeof levy_el);\n", elem_size));
            self.fmt_value_stmts("dst", "cap", "pos", elem, "&levy_el", 0, s, "        ");
            s.push_str("    }\n");
        }
        s.push_str("    pos = levy_buf_append_lit(dst, cap, pos, \"]\");\n    return pos;\n}\n");
    }

    fn read_len_expr(&self, len_size: u64, ptr: &str) -> String {
        match len_size {
            1 => format!("((uint64_t)levy_read_u8({ptr}))"),
            2 => format!("((uint64_t)levy_read_u16({ptr}))"),
            4 => format!("((uint64_t)levy_read_u32({ptr}))"),
            _ => format!("levy_read_u64({ptr})"),
        }
    }

    fn len_write_stmt(&self, len_size: u64, ptr: &str, val: &str, indent: &str) -> String {
        match len_size {
            1 => format!("{indent}levy_write_u8({ptr}, (uint8_t)({val}));\n"),
            2 => format!("{indent}levy_write_u16({ptr}, (uint16_t)({val}));\n"),
            4 => format!("{indent}levy_write_u32({ptr}, (uint32_t)({val}));\n"),
            _ => format!("{indent}levy_write_u64({ptr}, (uint64_t)({val}));\n"),
        }
    }

    fn emit_eq_ptr(&self, s: &mut String, ty: IrType, pa: &str, pb: &str, tag: &str, indent: &str) {
        if ty == IrType::Unit || ty == IrType::Never {
            return;
        }
        match ty {
            IrType::SliceU8 => {
                s.push_str(&format!(
                    "{indent}if (!levy_slice_eq(levy_read_slice({pa}), levy_read_slice({pb}))) return false;\n"
                ));
            }
            IrType::Agg(j) => {
                let cname = self.c_type(ty);
                s.push_str(&format!(
                    "{indent}{cname} av_{tag}; memcpy(&av_{tag}, {pa}, sizeof av_{tag});\n{indent}{cname} bv_{tag}; memcpy(&bv_{tag}, {pb}, sizeof bv_{tag});\n{indent}if (!levy_eq_agg_{j}(av_{tag}, bv_{tag})) return false;\n"
                ));
            }
            t => {
                let suf = type_suffix(t);
                s.push_str(&format!(
                    "{indent}if (!(levy_read_{suf}({pa}) == levy_read_{suf}({pb}))) return false;\n"
                ));
            }
        }
    }

    fn emit_eq_field(&self, s: &mut String, ty: IrType, off: u64, idx: usize, indent: &str) {
        if ty == IrType::Unit || ty == IrType::Never {
            return;
        }
        let pa = format!("(const unsigned char *)&a + {off}");
        let pb = format!("(const unsigned char *)&b + {off}");
        match ty {
            IrType::SliceU8 => {
                s.push_str(&format!(
                    "{indent}if (!levy_slice_eq(levy_read_slice({pa}), levy_read_slice({pb}))) return false;\n"
                ));
            }
            IrType::Agg(j) => {
                let cname = self.c_type(ty);
                s.push_str(&format!(
                    "{indent}{cname} av{idx}; memcpy(&av{idx}, {pa}, sizeof av{idx});\n{indent}{cname} bv{idx}; memcpy(&bv{idx}, {pb}, sizeof bv{idx});\n{indent}if (!levy_eq_agg_{j}(av{idx}, bv{idx})) return false;\n"
                ));
            }
            t => {
                let suf = type_suffix(t);
                s.push_str(&format!(
                    "{indent}if (!(levy_read_{suf}({pa}) == levy_read_{suf}({pb}))) return false;\n"
                ));
            }
        }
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
        let ret = self.c_type(f.ret);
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
                lines.push(Self::line(1, &format!("return ({})({});", ret, self.zero_value(f.ret))));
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
                self.c_type(ret),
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
                let _ = span;
                if ty == IrType::Unit || ty == IrType::Never {
                    if let Some(init) = init {
                        let e = self.emit_expr(init, depth);
                        lines.extend(e.pre);
                        if !e.code.is_empty() {
                            lines.push(Self::line(depth, &format!("(void)({});", e.code)));
                        }
                    }
                    return;
                }
                if let Some(init) = init {
                    let e = self.emit_expr(init, depth);
                    lines.extend(e.pre);
                    let val = self.convert_code(ty, init.ty, &e.code);
                    lines.push(Self::line(depth, &format!("{} {} = {};", self.c_type(ty), name, val)));
                } else {
                    lines.push(Self::line(
                        depth,
                        &format!("{} {} = {};", self.c_type(ty), name, self.zero_value(ty)),
                    ));
                }
                lines.push(Self::line(depth, &format!("(void){};", name)));
            }
            IrStmt::Assign { local, op, rhs, span } => {
                let _ = span;
                let ty = self.local_type(*local);
                let name = self.local_c_name(*local);
                if ty == IrType::Unit || ty == IrType::Never {
                    let e = self.emit_expr(rhs, depth);
                    lines.extend(e.pre);
                    if !e.code.is_empty() {
                        lines.push(Self::line(depth, &format!("(void)({});", e.code)));
                    }
                    return;
                }
                if *op == AssignOp::Eq {
                    let e = self.emit_expr(rhs, depth);
                    lines.extend(e.pre);
                    let val = self.convert_code(ty, e.ty, &e.code);
                    lines.push(Self::line(depth, &format!("{} = {};", name, val)));
                } else {
                    let old = self.tmp_name("old");
                    lines.push(Self::line(
                        depth,
                        &format!("{} {} = {};", self.c_type(ty), old, name),
                    ));
                    let e = self.emit_expr(rhs, depth);
                    lines.extend(e.pre);
                    let rv = self.tmp_name("rhs");
                    lines.push(Self::line(
                        depth,
                        &format!("{} {} = ({})({});", self.c_type(ty), rv, self.c_type(ty), e.code),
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
            IrStmt::AssignPlace { place, op, rhs, span } => {
                let _ = span;
                let pty = place.ty();
                if pty != IrType::Unit && pty != IrType::Never {
                    let (ptr, _) = self.emit_place_ptr(place, depth, lines);
                    let e = self.emit_expr(rhs, depth);
                    lines.extend(e.pre);
                    if *op == AssignOp::Eq {
                        let val = self.convert_code(pty, e.ty, &e.code);
                        let tmp = self.tmp_name("pv");
                        lines.push(Self::line(
                            depth,
                            &format!("{} {} = {};", self.c_type(pty), tmp, val),
                        ));
                        lines.push(Self::line(
                            depth,
                            &format!(
                                "memcpy((unsigned char *)({}), &{}, sizeof {});",
                                ptr, tmp, tmp
                            ),
                        ));
                        lines.push(Self::line(depth, &format!("(void){};", tmp)));
                    } else {
                        let old = self.tmp_name("pold");
                        lines.push(Self::line(
                            depth,
                            &format!("{} {};", self.c_type(pty), old),
                        ));
                        lines.push(Self::line(
                            depth,
                            &format!(
                                "memcpy(&{}, (const unsigned char *)({}), sizeof {});",
                                old, ptr, old
                            ),
                        ));
                        let rv = self.tmp_name("prhs");
                        let rval = self.convert_code(pty, e.ty, &e.code);
                        lines.push(Self::line(
                            depth,
                            &format!("{} {} = {};", self.c_type(pty), rv, rval),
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
                        let expr = self.calc_binary(bop, pty, &old, &rv, depth);
                        let nv = self.tmp_name("pnew");
                        lines.push(Self::line(
                            depth,
                            &format!("{} {} = {};", self.c_type(pty), nv, expr),
                        ));
                        lines.push(Self::line(
                            depth,
                            &format!(
                                "memcpy((unsigned char *)({}), &{}, sizeof {});",
                                ptr, nv, nv
                            ),
                        ));
                        lines.push(Self::line(depth, &format!("(void){};", nv)));
                    }
                } else {
                    let e = self.emit_expr(rhs, depth);
                    lines.extend(e.pre);
                    if !e.code.is_empty() {
                        lines.push(Self::line(depth, &format!("(void)({});", e.code)));
                    }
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
                    &format!("{} {} = ({})({});", self.c_type(ty), stmp, self.c_type(ty), s.code),
                ));
                let e = self.emit_expr(end, depth);
                lines.extend(e.pre);
                let etmp = self.tmp_name("end");
                lines.push(Self::line(
                    depth,
                    &format!("{} {} = ({})({});", self.c_type(ty), etmp, self.c_type(ty), e.code),
                ));
                lines.push(Self::line(
                    depth,
                    &format!("{} {} = {};", self.c_type(ty), name, stmp),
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
                    &format!("{} = ({})({} + 1);", name, self.c_type(ty), name),
                ));
                lines.push(Self::line(depth, "}"));
            }
            IrStmt::ForEach { local, index_local, iter, body, span } => {
                let _ = span;
                if let Some((data, len, info)) = self.emit_base_parts(iter, depth, lines) {
                    let ltmp = self.tmp_name("flen");
                    lines.push(Self::line(
                        depth,
                        &format!("int64_t {} = (int64_t)({});", ltmp, len),
                    ));
                    let dtmp = self.tmp_name("fdata");
                    lines.push(Self::line(
                        depth,
                        &format!(
                            "const unsigned char *{} = (const unsigned char *)({});",
                            dtmp, data
                        ),
                    ));
                    lines.push(Self::line(depth, &format!("(void){};", dtmp)));
                    let itmp = self.tmp_name("fi");
                    lines.push(Self::line(
                        depth,
                        &format!(
                            "for (int64_t {} = 0; {} < {}; {}++) {{",
                            itmp, itmp, ltmp, itmp
                        ),
                    ));
                    if let Some(loc) = local {
                        let lty = self.local_type(*loc);
                        if lty != IrType::Unit && lty != IrType::Never {
                            let name = self.local_c_name(*loc);
                            let cty = self.c_type(lty);
                            lines.push(Self::line(depth + 1, &format!("{} {};", cty, name)));
                            lines.push(Self::line(
                                depth + 1,
                                &format!(
                                    "memcpy(&{}, {} + (size_t){} * (size_t){}u, sizeof {});",
                                    name, dtmp, itmp, info.elem_size, name
                                ),
                            ));
                            lines.push(Self::line(depth + 1, &format!("(void){};", name)));
                        }
                    }
                    if let Some(iloc) = index_local {
                        let ity = self.local_type(*iloc);
                        if ity != IrType::Unit && ity != IrType::Never {
                            let name = self.local_c_name(*iloc);
                            let cty = self.c_type(ity);
                            lines.push(Self::line(
                                depth + 1,
                                &format!("{} {} = ({}){};", cty, name, cty, itmp),
                            ));
                            lines.push(Self::line(depth + 1, &format!("(void){};", name)));
                        }
                    }
                    self.emit_loop_body(body, depth + 1, lines);
                    lines.push(Self::line(depth, "}"));
                }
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
            IrExprKind::Char(c) => format!("(({})(UINT32_C({})))", self.c_type(e.ty), c),
            IrExprKind::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
            IrExprKind::Str(id) => {
                let len = self.prog.strings.get(*id).map(|s| s.len()).unwrap_or(0);
                format!("((levy_slice){{ (void *)levy_str_{}, {} }})", id, len)
            }
            IrExprKind::Local(id) => {
                let lty = self.local_type(*id);
                if lty == IrType::Unit || lty == IrType::Never {
                    String::new()
                } else {
                    self.local_c_name(*id)
                }
            }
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
                                format!("(({}) -((({}){}) + 1))", self.c_type(e.ty), self.c_type(e.ty), mx)
                            } else {
                                format!("(({})(-(({}){})))", self.c_type(e.ty), self.c_type(e.ty), c_int_literal(*v, e.ty))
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
                                format!("(({})(~({})))", self.c_type(e.ty), inner.code)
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
                        &format!("{} {} = ({});", self.c_type(lt), ltmp, l.code),
                    ));
                    let r = self.emit_expr(rhs, depth);
                    pre.extend(r.pre);
                    let rt = r.ty;
                    let rtmp = self.tmp_name("r");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", self.c_type(rt), rtmp, r.code),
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
                    format!("(({})({}))", self.c_type(*to), inner.code)
                } else {
                    format!("levy_cast_{}_{}(({})({}), {}, __FILE__, __LINE__)", f, t, self.c_type(*from), inner.code, check)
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
                        &format!("{} {} = ({});", self.c_type(av.ty), tmp, av.code),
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
                        let val = self.convert_code(e.ty, t.ty, &t.code);
                        pre.push(Self::line(
                            depth,
                            &format!("{} {} = {};", self.c_type(e.ty), tmp, val),
                        ));
                        tmp
                    }
                } else if e.ty == IrType::Unit || e.ty == IrType::Never {
                    String::new()
                } else {
                    let tmp = self.tmp_name("blk");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = {};", self.c_type(e.ty), tmp, self.zero_value(e.ty)),
                    ));
                    tmp
                }
            }
            IrExprKind::Zero => self.zero_value(e.ty),
            IrExprKind::AggregateLit { agg, fields } => {
                self.emit_aggregate_literal(*agg, None, fields, depth, &mut pre)
            }
            IrExprKind::EnumLit { agg, variant, fields } => {
                self.emit_aggregate_literal(*agg, Some(*variant), fields, depth, &mut pre)
            }
            IrExprKind::Field { base, offset } => {
                let bv = self.emit_expr(base, depth);
                pre.extend(bv.pre);
                if e.ty == IrType::Unit || e.ty == IrType::Never {
                    if !bv.code.is_empty() {
                        pre.push(Self::line(depth, &format!("(void)({});", bv.code)));
                    }
                    String::new()
                } else {
                    let btmp = self.tmp_name("fbase");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = {};", self.c_type(bv.ty), btmp, bv.code),
                    ));
                    let ftmp = self.tmp_name("fld");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {};", self.c_type(e.ty), ftmp),
                    ));
                    pre.push(Self::line(
                        depth,
                        &format!("memcpy(&{}, (const unsigned char *)&{} + {}, sizeof {});", ftmp, btmp, offset, ftmp),
                    ));
                    ftmp
                }
            }
            IrExprKind::PlaceRead(place) => {
                let pty = place.ty();
                if pty == IrType::Unit || pty == IrType::Never {
                    String::new()
                } else {
                    let (ptr, _) = self.emit_place_ptr(place, depth, &mut pre);
                    let tmp = self.tmp_name("pr");
                    pre.push(Self::line(depth, &format!("{} {};", self.c_type(pty), tmp)));
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "memcpy(&{}, (const unsigned char *)({}), sizeof {});",
                            tmp, ptr, tmp
                        ),
                    ));
                    tmp
                }
            }
            IrExprKind::ArrayLit { agg, elems } => {
                self.emit_aggregate_literal(*agg, None, elems, depth, &mut pre)
            }
            IrExprKind::ArrayRepeat { agg, value, count } => {
                self.emit_array_repeat(*agg, value, *count, depth, &mut pre)
            }
            IrExprKind::Len { base } => {
                let info = array_like_info(&self.prog.aggregates, base.ty);
                if let Some(info) = info {
                    match info.kind {
                        ArrayLikeKind::Fixed(n) => {
                            let (sp, _) = self.emit_storage_ptr(base, depth, &mut pre);
                            pre.push(Self::line(depth, &format!("(void)({});", sp)));
                            format!("INT64_C({})", n)
                        }
                        ArrayLikeKind::Bounded { len_size, .. } => {
                            let (sp, _) = self.emit_storage_ptr(base, depth, &mut pre);
                            let read = self.read_len_expr(
                                len_size,
                                &format!("(const unsigned char *)({})", sp),
                            );
                            format!("((int64_t)({}))", read)
                        }
                        ArrayLikeKind::Slice => {
                            let (sp, _) = self.emit_storage_ptr(base, depth, &mut pre);
                            if base.ty == IrType::SliceU8 {
                                let st = self.tmp_name("sl");
                                let tmp = self.tmp_name("lenv");
                                pre.push(Self::line(
                                    depth,
                                    &format!(
                                        "levy_slice {} = levy_read_slice((const unsigned char *)({}));",
                                        st, sp
                                    ),
                                ));
                                pre.push(Self::line(
                                    depth,
                                    &format!("int64_t {} = (int64_t){}.len;", tmp, st),
                                ));
                                tmp
                            } else {
                                let tmp = self.tmp_name("lenv");
                                pre.push(Self::line(
                                    depth,
                                    &format!(
                                        "int64_t {} = levy_read_i64((const unsigned char *)({}) + 8);",
                                        tmp, sp
                                    ),
                                ));
                                tmp
                            }
                        }
                    }
                } else {
                    "0".to_string()
                }
            }
            IrExprKind::Index { base, index, checked } => {
                let parts = self.emit_base_parts(base, depth, &mut pre);
                if let Some((data, len, info)) = parts {
                    let ixv = self.emit_expr(index, depth);
                    pre.extend(ixv.pre);
                    let itmp = self.tmp_name("idx");
                    pre.push(Self::line(
                        depth,
                        &format!("int64_t {} = (int64_t)({});", itmp, ixv.code),
                    ));
                    if *checked {
                        pre.push(Self::line(
                            depth,
                            &format!(
                                "if ({} < 0 || {} >= {}) levy_bounds_abort(__FILE__, __LINE__);",
                                itmp, itmp, len
                            ),
                        ));
                    } else {
                        pre.push(Self::line(depth, &format!("(void)({});", len)));
                    }
                    if e.ty == IrType::Unit || e.ty == IrType::Never {
                        pre.push(Self::line(depth, &format!("(void)({});", data)));
                        String::new()
                    } else {
                        let tmp = self.tmp_name("iv");
                        pre.push(Self::line(
                            depth,
                            &format!("{} {};", self.c_type(e.ty), tmp),
                        ));
                        pre.push(Self::line(
                            depth,
                            &format!(
                                "memcpy(&{}, (const unsigned char *)({}) + (size_t){} * (size_t){}u, sizeof {});",
                                tmp, data, itmp, info.elem_size, tmp
                            ),
                        ));
                        tmp
                    }
                } else {
                    "0".to_string()
                }
            }
            IrExprKind::SliceExpr { base, lo, hi, inclusive } => {
                let parts = self.emit_base_parts(base, depth, &mut pre);
                if let Some((data, len, info)) = parts {
                    let lo_tmp = self.tmp_name("slo");
                    let lo_code = if let Some(l) = lo {
                        let v = self.emit_expr(l, depth);
                        pre.extend(v.pre);
                        v.code
                    } else {
                        "0".to_string()
                    };
                    pre.push(Self::line(
                        depth,
                        &format!("int64_t {} = (int64_t)({});", lo_tmp, lo_code),
                    ));
                    let end_tmp = self.tmp_name("send");
                    if let Some(h) = hi {
                        let hv = self.emit_expr(h, depth);
                        pre.extend(hv.pre);
                        let htmp = self.tmp_name("shi");
                        pre.push(Self::line(
                            depth,
                            &format!("int64_t {} = (int64_t)({});", htmp, hv.code),
                        ));
                        if *inclusive {
                            pre.push(Self::line(
                                depth,
                                &format!(
                                    "if ({} < 0 || {} >= {}) levy_bounds_abort(__FILE__, __LINE__);",
                                    htmp, htmp, len
                                ),
                            ));
                            pre.push(Self::line(
                                depth,
                                &format!("int64_t {} = (int64_t)({} + 1);", end_tmp, htmp),
                            ));
                        } else {
                            pre.push(Self::line(
                                depth,
                                &format!(
                                    "if ({} < 0 || {} > {}) levy_bounds_abort(__FILE__, __LINE__);",
                                    htmp, htmp, len
                                ),
                            ));
                            pre.push(Self::line(
                                depth,
                                &format!("int64_t {} = {};", end_tmp, htmp),
                            ));
                        }
                    } else {
                        pre.push(Self::line(
                            depth,
                            &format!("int64_t {} = (int64_t)({});", end_tmp, len),
                        ));
                    }
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "if ({} < 0 || {} > {} || {} < 0 || {} > {}) levy_bounds_abort(__FILE__, __LINE__);",
                            lo_tmp, lo_tmp, end_tmp, end_tmp, end_tmp, len
                        ),
                    ));
                    let nlen_tmp = self.tmp_name("slen");
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "int64_t {} = (int64_t)({} - {});",
                            nlen_tmp, end_tmp, lo_tmp
                        ),
                    ));
                    let ndata_tmp = self.tmp_name("sdata");
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "void *{} = ({} == 0) ? (void *)({}) : (void *)((unsigned char *)({}) + (size_t){} * (size_t){}u);",
                            ndata_tmp, nlen_tmp, data, data, lo_tmp, info.elem_size
                        ),
                    ));
                    self.emit_make_slice(e.ty, &ndata_tmp, &nlen_tmp, depth, &mut pre)
                } else {
                    "0".to_string()
                }
            }
            IrExprKind::SliceFrom { base } => {
                if let Some((data, len, _)) = self.emit_base_parts(base, depth, &mut pre) {
                    self.emit_make_slice(e.ty, &data, &len, depth, &mut pre)
                } else {
                    "0".to_string()
                }
            }
            IrExprKind::Sizeof(n) => {
                format!("(({})(UINT64_C({})))", self.c_type(e.ty), n)
            }
            IrExprKind::Match { scrut, arms } => {
                self.emit_match(scrut, arms, e.ty, depth, &mut pre)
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
                &format!("{} {} = {};", self.c_type(ty), tmp, self.zero_value(ty)),
            ));
            pre.push(Self::line(depth, &format!("if ({}) {{", ctmp)));
            self.emit_block(then_block, depth + 1, pre);
            if let Some(t) = &then_block.tail {
                let tv = self.emit_expr(t, depth + 1);
                pre.extend(tv.pre);
                let val = self.convert_code(ty, tv.ty, &tv.code);
                pre.push(Self::line(depth + 1, &format!("{} = {};", tmp, val)));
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
                    let val = self.convert_code(ty, tv.ty, &tv.code);
                    pre.push(Self::line(depth, &format!("{} = {};", tmp, val)));
                } else if !tv.code.is_empty() {
                    pre.push(Self::line(depth, &format!("(void)({});", tv.code)));
                }
            }
        } else {
            let ev = self.emit_expr(eb, depth);
            pre.extend(ev.pre);
            if let Some((tmp, ty)) = target {
                let val = self.convert_code(ty, ev.ty, &ev.code);
                pre.push(Self::line(depth, &format!("{} = {};", tmp, val)));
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
                    if av.ty == IrType::Unit || av.ty == IrType::Never {
                        pre.push(Self::line(
                            depth,
                            &format!("{} = levy_buf_append_lit({}, sizeof {}, {}, \"()\");", pos, buf, buf, pos),
                        ));
                        continue;
                    }
                    let tmp = self.tmp_name("sa");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", self.c_type(av.ty), tmp, av.code),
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
                        IrType::Agg(j) => format!(
                            "{} = levy_fmt_agg_{}({}, sizeof {}, {}, &{});",
                            pos, j, buf, buf, pos, tmp
                        ),
                        IrType::Unit | IrType::Never => format!(
                            "{} = levy_buf_append_lit({}, sizeof {}, {}, \"()\");",
                            pos, buf, buf, pos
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
                        &format!("{} {} = ({});", self.c_type(av.ty), tmp, av.code),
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
        let ct = self.c_type(ty);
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
                } else if let IrType::Agg(j) = lt {
                    let call = format!("levy_eq_agg_{}({}, {})", j, a, b);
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
        IrType::Agg(_) => "(levy_aggregate){0}",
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
