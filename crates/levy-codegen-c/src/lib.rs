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
    array_like_info, dump_ir, ArrayLikeInfo, ArrayLikeKind, IrAggKind, IrBlock, IrContractKind,
    IrExpr, IrExprKind, IrFunction, IrFunctionContracts, IrPattern, IrPlace, IrProgram, IrStmt,
    IrType, QueueOpKind,
};
use levy_sema::types::BuiltinKind;
use std::collections::HashMap;

mod ffi;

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
    if prog.entry().is_none() && !prog.has_exports() {
        return Err(vec![Diagnostic::error(
            "E1001",
            "program has no `fn main()` entry point",
            Span::dummy(),
        )]);
    }
    generate_translation_unit(prog, sm, opts)
}

/// A Levy source library can expose only `pub` items to its consumers.
/// It need not have a program entry point or any C ABI exports.
pub fn generate_translation_unit(
    prog: &IrProgram,
    sm: &SourceMap,
    opts: CodegenOptions,
) -> Result<String, Vec<Diagnostic>> {
    let mut gen = Gen {
        prog,
        sm,
        opts,
        out: String::new(),
        tmp: 0,
        local_map: HashMap::new(),
        funcs: HashMap::new(),
        func_ret_stack: HashMap::new(),
        cur_func_saves: Vec::new(),
        scope_saves: Vec::new(),
        loop_scope_depths: Vec::new(),
        continue_labels: Vec::new(),
        cur_ret: IrType::Unit,
        cur_target_id: 0,
        defer_scopes: Vec::new(),
        loop_defer_depths: Vec::new(),
        endpoint_scopes: Vec::new(),
        loop_endpoint_depths: Vec::new(),
        cur_fn_is_thread: false,
        in_cleanup: 0,
        pure_expr_depth: 0,
        in_refinement: false,
        cur_contracts: IrFunctionContracts::default(),
        flat_order: Vec::new(),
        flat_ids: HashMap::new(),
        diags: Vec::new(),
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
    func_ret_stack: HashMap<u32, bool>,
    cur_func_saves: Vec<(u32, String)>,
    scope_saves: Vec<Vec<(u32, String)>>,
    loop_scope_depths: Vec<usize>,
    continue_labels: Vec<Option<String>>,
    cur_ret: IrType,
    cur_target_id: i32,
    defer_scopes: Vec<Vec<(u32, IrBlock)>>,
    loop_defer_depths: Vec<usize>,
    endpoint_scopes: Vec<Vec<(u32, i32)>>,
    loop_endpoint_depths: Vec<usize>,
    cur_fn_is_thread: bool,
    in_cleanup: usize,
    pure_expr_depth: usize,
    in_refinement: bool,
    cur_contracts: IrFunctionContracts,
    flat_order: Vec<IrType>,
    flat_ids: HashMap<IrType, usize>,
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
        IrType::Ref(_) => "void *",
        IrType::Queue(_) | IrType::Sender(_) | IrType::Receiver(_) => "levy_queue *",
        IrType::Thread => "int64_t",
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
        IrType::Ref(_) => "ref",
        IrType::Queue(_) => "queue",
        IrType::Sender(_) => "sender",
        IrType::Receiver(_) => "receiver",
        IrType::Thread => "thread",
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
            if !f.linkage.is_extern() {
                self.funcs.insert(f.def_id, f.c_name.clone());
                self.func_ret_stack.insert(f.def_id, f.ret_stack_param);
            }
        }
        self.collect_flat_helpers();
        self.emit_preamble();
        for f in &self.prog.functions {
            if f.linkage.is_extern() {
                self.emit_extern_prototype(f);
            } else {
                self.emit_prototype(f);
            }
        }
        self.emit_thread_trampoline_prototypes();
        self.out.push('\n');
        self.emit_globals_init();
        for f in &self.prog.functions {
            if f.linkage.is_extern() {
                continue;
            }
            self.emit_function(f);
            if f.linkage.is_export() {
                self.emit_export_wrapper(f);
            }
        }
        self.emit_thread_trampolines();
        self.emit_main_wrapper();
    }

    fn emit_preamble(&mut self) {
        let mut s = String::new();
        s.push_str("/* Generated by levyc (C11 backend). Do not edit by hand. */\n");
        s.push_str("#if defined(__clang__)\n#pragma clang diagnostic ignored \"-Wunused-function\"\n#endif\n");
        s.push_str("#if defined(__GNUC__) && !defined(__clang__)\n#pragma GCC diagnostic ignored \"-Wunused-function\"\n#endif\n");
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
        s.push_str(&self.contract_table_source());
        s.push_str("\n");
        s.push_str("void levy_init(int argc, char **argv);\nvoid levy_exit(void);\n");
        s.push_str("static levy_ctx levy_global_ctx;\nstatic bool levy_global_ctx_ready = false;\n\n");
        s.push_str(&self.common_helpers());
        s.push_str(&self.packed_helpers());
        s.push_str(&self.arith_helpers());
        s.push_str(&self.cast_helpers());
        s.push_str(&self.aggregate_helpers());
        s.push_str(&self.flat_helpers());
        s.push_str(&self.globals_struct_def());
        s.push_str(&self.thread_arg_structs());
        s.push_str(&self.ffi_array_typedefs());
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

    fn contract_table_source(&self) -> String {
        let mut s = String::new();
        if self.prog.contracts.is_empty() {
            s.push_str("const LevyContract levy_contracts[1] = { {\"\", \"\", \"\", 0, LEVY_CONTRACT_REQUIRES} };\n");
            s.push_str("const size_t levy_contracts_len = 0;\n");
            return s;
        }
        s.push_str("const LevyContract levy_contracts[] = {\n");
        for c in &self.prog.contracts {
            let (line, file) = self.contract_location(c.span);
            let kind = match c.kind {
                IrContractKind::Requires => "LEVY_CONTRACT_REQUIRES",
                IrContractKind::Ensures => "LEVY_CONTRACT_ENSURES",
                IrContractKind::EnsuresErr => "LEVY_CONTRACT_ENSURES_ERR",
                IrContractKind::Invariant => "LEVY_CONTRACT_INVARIANT",
                IrContractKind::Decreases => "LEVY_CONTRACT_DECREASES",
                IrContractKind::Refinement => "LEVY_CONTRACT_REFINEMENT",
                IrContractKind::Assert => "LEVY_CONTRACT_ASSERT",
            };
            s.push_str(&format!(
                "    {{ \"{}\", \"{}\", \"{}\", {}u, {} }},\n",
                escape_c_string(&c.fn_name),
                escape_c_string(&c.expr),
                escape_c_string(&file),
                line,
                kind
            ));
        }
        s.push_str("};\n");
        s.push_str("const size_t levy_contracts_len = sizeof(levy_contracts) / sizeof(levy_contracts[0]);\n");
        s
    }

    fn contract_location(&self, span: Span) -> (u32, String) {
        if span.is_dummy() {
            return (1, "<generated>".to_string());
        }
        let (line, _) = self.sm.line_col(span);
        let file = self
            .sm
            .file(span.source)
            .and_then(|f| f.path.as_ref())
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| {
                let n = self.sm.file_name(span.source);
                std::path::Path::new(n)
                    .file_name()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_else(|| n.to_string())
            });
        (line, file)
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

typedef struct {
    levy_ctx *ctx;
    unsigned char *hdr;
    char *dst;
    size_t cap;
    int pos;
} levy_builder;

static inline void levy_b_append_bytes(levy_builder *b, const void *data, size_t n) {
    if (n == 0 || data == NULL) return;
    if (b->hdr != NULL) {
        levy_dyn_append_bytes(b->ctx, b->hdr, data, (int64_t)n, __FILE__, __LINE__);
    } else if (b->dst != NULL) {
        levy_slice s;
        s.data = (void *)data;
        s.len = (int64_t)n;
        b->pos = levy_buf_append_slice(b->dst, b->cap, b->pos, s);
    }
}

static inline void levy_b_append_slice(levy_builder *b, levy_slice s) {
    if (s.len <= 0 || s.data == NULL) return;
    levy_b_append_bytes(b, s.data, (size_t)s.len);
}

static inline void levy_b_append_lit(levy_builder *b, const char *s) {
    if (s == NULL) return;
    levy_b_append_bytes(b, s, strlen(s));
}

static inline void levy_b_append_i64(levy_builder *b, int64_t v) {
    char tmp[32];
    int n = snprintf(tmp, sizeof tmp, "%" PRId64, v);
    if (n > 0 && (size_t)n < sizeof tmp) levy_b_append_bytes(b, tmp, (size_t)n);
}

static inline void levy_b_append_u64(levy_builder *b, uint64_t v) {
    char tmp[32];
    int n = snprintf(tmp, sizeof tmp, "%" PRIu64, v);
    if (n > 0 && (size_t)n < sizeof tmp) levy_b_append_bytes(b, tmp, (size_t)n);
}

static inline void levy_b_append_f64(levy_builder *b, double v) {
    char tmp[64];
    int n = snprintf(tmp, sizeof tmp, "%.17g", v);
    if (n > 0 && (size_t)n < sizeof tmp) levy_b_append_bytes(b, tmp, (size_t)n);
}

static inline void levy_b_append_f32(levy_builder *b, float v) {
    char tmp[48];
    int n = snprintf(tmp, sizeof tmp, "%.9g", (double)v);
    if (n > 0 && (size_t)n < sizeof tmp) levy_b_append_bytes(b, tmp, (size_t)n);
}

static inline void levy_b_append_char(levy_builder *b, uint32_t c) {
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
    levy_b_append_bytes(b, tmp, n);
}

static inline void levy_b_append_bool(levy_builder *b, bool v) {
    levy_b_append_lit(b, v ? "true" : "false");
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
            let wrap_div = format!(
                r#"static inline {ty} levy_wrap_div_{suf}({ty} a, {ty} b, const char *file, int line) {{
  if (b == 0) levy_divzero_abort(file, line);
  if (a == {mn} && b == ({ty})-1) return {mn};
  return ({ty})(a / b);
}}
"#,
                ty = ty,
                suf = suf,
                mn = mn
            );
            let wrap_mod = format!(
                r#"static inline {ty} levy_wrap_mod_{suf}({ty} a, {ty} b, const char *file, int line) {{
  if (b == 0) levy_divzero_abort(file, line);
  if (a == {mn} && b == ({ty})-1) return ({ty})0;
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
            s.push_str(&wrap_div);
            s.push_str(&wrap_mod);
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

    fn stack_expr(&self, sid: u32) -> String {
        if sid == levy_ir::RET_DST_STACK {
            "levy_dst_stack".to_string()
        } else {
            format!("(size_t){}u", sid)
        }
    }

    fn ref_inner(&self, ty: IrType) -> Option<(IrType, bool)> {
        match ty {
            IrType::Ref(i) => self.prog.refs.get(i as usize).map(|r| (r.inner, r.is_const)),
            _ => None,
        }
    }

    fn dyn_mode(seq: levy_ir::DynSeqKind) -> i32 {
        match seq {
            levy_ir::DynSeqKind::Frozen => 0,
            levy_ir::DynSeqKind::Grow => 1,
            levy_ir::DynSeqKind::GrowShrink => 2,
            levy_ir::DynSeqKind::BoundedRuntime => 3,
        }
    }

    fn emit_header_ptr(
        &mut self,
        base: &IrExpr,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        if self.ref_inner(base.ty).is_some() {
            let ev = self.emit_expr(base, depth);
            pre.extend(ev.pre);
            let h = self.tmp_name("hdrp");
            pre.push(Self::line(depth, &format!("void *{} = (void *)({});", h, ev.code)));
            h
        } else {
            let (sp, _) = self.emit_storage_ptr(base, depth, pre);
            let h = self.tmp_name("hdrp");
            pre.push(Self::line(depth, &format!("void *{} = (void *)({});", h, sp)));
            h
        }
    }

    fn emit_dyn_lit(
        &mut self,
        agg: u32,
        elems: Option<&[IrExpr]>,
        repeat: Option<(&IrExpr, u64)>,
        stack: u32,
        ty: IrType,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let Some(IrAggKind::DynArray { elem, elem_size, seq }) =
            self.prog.aggregates.get(agg as usize).map(|a| a.kind.clone())
        else {
            return self.zero_value(ty);
        };
        let cname = self.prog.aggregates.get(agg as usize).map(|a| a.c_name.clone()).unwrap_or_else(|| "levy_aggregate".to_string());
        let tmp = self.tmp_name("dyn");
        pre.push(Self::line(depth, &format!("{} {} = {{0}};", cname, tmp)));
        let mode = match seq {
            levy_ir::DynSeqKind::Frozen => 0,
            levy_ir::DynSeqKind::Grow => 1,
            levy_ir::DynSeqKind::GrowShrink => 2,
            levy_ir::DynSeqKind::BoundedRuntime => 3,
        };
        let count = match (elems, repeat) {
            (Some(es), _) => es.len() as u64,
            (_, Some((_, n))) => n,
            _ => 0,
        };
        let init_cap = if mode == 1 || mode == 2 { 0 } else { count as i64 };
        let sid = self.stack_expr(stack);
        pre.push(Self::line(
            depth,
            &format!(
                "levy_dyn_init(ctx, (unsigned char *)&{}, (size_t){}u, INT64_C({}), {}, (int64_t)({}), __FILE__, __LINE__);",
                tmp, elem_size, init_cap, mode, sid
            ),
        ));
        if let Some(es) = elems {
            for el in es {
                if elem == IrType::Unit || elem == IrType::Never {
                    let ev = self.emit_expr(el, depth);
                    pre.extend(ev.pre);
                    if !ev.code.is_empty() {
                        pre.push(Self::line(depth, &format!("(void)({});", ev.code)));
                    }
                    continue;
                }
                let ev = self.emit_expr(el, depth);
                pre.extend(ev.pre);
                let et = self.c_type(elem);
                let vtmp = self.tmp_name("dv");
                pre.push(Self::line(depth, &format!("{} {} = ({});", et, vtmp, self.convert_code(elem, el.ty, &ev.code))));
                pre.push(Self::line(
                    depth,
                    &format!(
                        "levy_dyn_push(ctx, (unsigned char *)&{}, &{}, (size_t){}u, {}, __FILE__, __LINE__);",
                        tmp, vtmp, elem_size, mode
                    ),
                ));
                pre.push(Self::line(depth, &format!("(void){};", vtmp)));
            }
        } else if let Some((value, n)) = repeat {
            if elem != IrType::Unit && elem != IrType::Never {
                let ev = self.emit_expr(value, depth);
                pre.extend(ev.pre);
                let et = self.c_type(elem);
                let vtmp = self.tmp_name("dv");
                pre.push(Self::line(depth, &format!("{} {} = ({});", et, vtmp, self.convert_code(elem, value.ty, &ev.code))));
                pre.push(Self::line(depth, &format!("for (uint64_t levy_i = 0; levy_i < UINT64_C({}); levy_i++) {{", n)));
                pre.push(Self::line(
                    depth + 1,
                    &format!(
                        "levy_dyn_push(ctx, (unsigned char *)&{}, &{}, (size_t){}u, {}, __FILE__, __LINE__);",
                        tmp, vtmp, elem_size, mode
                    ),
                ));
                pre.push(Self::line(depth, "}"));
                pre.push(Self::line(depth, &format!("(void){};", vtmp)));
            }
        }
        tmp
    }

    fn emit_dyn_method(
        &mut self,
        kind: &IrExprKind,
        ty: IrType,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let base: &IrExpr = match kind {
            IrExprKind::ArrayPush { base, .. }
            | IrExprKind::ArrayAppend { base, .. }
            | IrExprKind::ArrayPop { base }
            | IrExprKind::ArrayPopN { base, .. }
            | IrExprKind::ArrayTruncate { base, .. }
            | IrExprKind::ArrayClear { base }
            | IrExprKind::ArrayReserve { base, .. }
            | IrExprKind::ArrayCapacity { base }
            | IrExprKind::ArrayIsEmpty { base }
            | IrExprKind::ArrayIndexOf { base, .. } => base,
            _ => return "0".to_string(),
        };
        let hptr = self.emit_header_ptr(base, depth, pre);
        let Some(info) = array_like_info(&self.prog.aggregates, self.ref_inner(base.ty).map(|(t, _)| t).unwrap_or(base.ty)) else {
            return "0".to_string();
        };
        let elem_size = info.elem_size;
        let is_dyn = matches!(info.kind, ArrayLikeKind::DynArray { .. });
        let (mode, _seq) = match info.kind {
            ArrayLikeKind::DynArray { seq } => (Self::dyn_mode(seq), Some(seq)),
            _ => (0, None),
        };
        let read_len = match info.kind {
            ArrayLikeKind::Bounded { len_size, .. } => self.read_len_expr(len_size, &format!("(const unsigned char *)({})", hptr)),
            ArrayLikeKind::DynArray { .. } => format!("levy_read_i64((const unsigned char *)({}) + 8)", hptr),
            ArrayLikeKind::Fixed(n) => format!("UINT64_C({})", n),
            ArrayLikeKind::Slice => format!("levy_read_i64((const unsigned char *)({}) + 8)", hptr),
        };
        let len_tmp = self.tmp_name("alen");
        pre.push(Self::line(depth, &format!("int64_t {} = (int64_t)({}); (void){};", len_tmp, read_len, len_tmp)));
        let cap_expr = match info.kind {
            ArrayLikeKind::Bounded { cap, .. } => format!("INT64_C({})", cap),
            ArrayLikeKind::Fixed(n) => format!("INT64_C({})", n),
            _ => format!("levy_read_i64((const unsigned char *)({}) + 16)", hptr),
        };
        match kind {
            IrExprKind::ArrayPush { value, .. } => {
                let elem = info.elem;
                let ev = self.emit_expr(value, depth);
                pre.extend(ev.pre);
                let et = self.c_type(elem);
                let vtmp = self.tmp_name("pv");
                pre.push(Self::line(depth, &format!("{} {} = ({});", et, vtmp, self.convert_code(elem, value.ty, &ev.code))));
                let slot = self.tmp_name("slot");
                if is_dyn {
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "void *{} = levy_dyn_push(ctx, (unsigned char *)({}), &{}, (size_t){}u, {}, __FILE__, __LINE__);",
                            slot, hptr, vtmp, elem_size, mode
                        ),
                    ));
                } else {
                    let cap_tmp = self.tmp_name("acap");
                    pre.push(Self::line(depth, &format!("int64_t {} = {};", cap_tmp, cap_expr)));
                    pre.push(Self::line(depth, &format!("if ({} >= {}) levy_capacity_abort(__FILE__, __LINE__);", len_tmp, cap_tmp)));
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "unsigned char *{} = (unsigned char *)({}) + {} + (size_t){} * (size_t){}u;",
                            slot, hptr, match info.kind { ArrayLikeKind::Bounded { len_size, .. } => len_size, _ => 0 }, len_tmp, elem_size
                        ),
                    ));
                    pre.push(Self::line(depth, &format!("memcpy({}, &{}, sizeof {});", slot, vtmp, vtmp)));
                    let len_size = match info.kind { ArrayLikeKind::Bounded { len_size, .. } => len_size, _ => 8 };
                    pre.push(Self::line(depth, self.len_write_stmt(len_size, &format!("(unsigned char *){}", hptr), &format!("{} + 1", len_tmp), "").trim_end()));
                }
                pre.push(Self::line(depth, &format!("(void){};", vtmp)));
                if ty == IrType::Unit || ty == IrType::Never {
                    pre.push(Self::line(depth, &format!("(void)({});", slot)));
                    String::new()
                } else if matches!(ty, IrType::Ref(_)) {
                    format!("(void *)({})", slot)
                } else {
                    format!("(void *)({})", slot)
                }
            }
            IrExprKind::ArrayAppend { value, .. } => {
                if let Some((src_data, src_len, sinfo)) = self.emit_base_parts(value, depth, pre) {
                    let elem_size = sinfo.elem_size;
                    if is_dyn {
                        pre.push(Self::line(
                            depth,
                            &format!(
                                "levy_dyn_append(ctx, (unsigned char *)({}), (const void *)({}), (int64_t)({}), (size_t){}u, {}, __FILE__, __LINE__);",
                                hptr, src_data, src_len, elem_size, mode
                            ),
                        ));
                    } else {
                        let i_tmp = self.tmp_name("ai");
                        pre.push(Self::line(depth, &format!("for (int64_t {} = 0; {} < (int64_t)({}); {}++) {{", i_tmp, i_tmp, src_len, i_tmp)));
                        let len_size = match info.kind { ArrayLikeKind::Bounded { len_size, .. } => len_size, _ => 0 };
                        let cap_tmp = self.tmp_name("acap");
                        pre.push(Self::line(depth + 1, &format!("int64_t {} = {};", cap_tmp, cap_expr)));
                        let cur_read = self.read_len_expr(len_size, &format!("(const unsigned char *)({})", hptr));
                        pre.push(Self::line(depth + 1, &format!("int64_t levy_cur = (int64_t)({});", cur_read)));
                        pre.push(Self::line(depth + 1, &format!("if (levy_cur >= {}) levy_capacity_abort(__FILE__, __LINE__);", cap_tmp)));
                        pre.push(Self::line(depth + 1, &format!("memcpy((unsigned char *)({}) + {} + (size_t)levy_cur * (size_t){}u, (const unsigned char *)({}) + (size_t){} * (size_t){}u, (size_t){}u);", hptr, len_size, elem_size, src_data, i_tmp, elem_size, elem_size)));
                        pre.push(Self::line(depth + 1, self.len_write_stmt(len_size, &format!("(unsigned char *){}", hptr), "levy_cur + 1", "").trim_end()));
                        pre.push(Self::line(depth, "}"));
                    }
                }
                String::new()
            }
            IrExprKind::ArrayIndexOf { value, .. } => {
                let data = match info.kind {
                    ArrayLikeKind::DynArray { .. } | ArrayLikeKind::Slice => format!("levy_read_cptr((const unsigned char *)({}) + 0)", hptr),
                    ArrayLikeKind::Bounded { len_size, .. } => format!("((const unsigned char *)({}) + {})", hptr, len_size),
                    ArrayLikeKind::Fixed(_) => format!("(const unsigned char *)({})", hptr),
                };
                let ve = self.emit_expr(value, depth);
                pre.extend(ve.pre);
                let dp = self.tmp_name("aidata");
                pre.push(Self::line(depth, &format!("const unsigned char *{} = (const unsigned char *)({});", dp, data)));
                let idx = self.tmp_name("aidx");
                pre.push(Self::line(depth, &format!(
                    "int64_t {} = levy_array_index_of({}, (int64_t)({}), (size_t){}u, (const void *)({}));",
                    idx, dp, len_tmp, elem_size, ve.code
                )));
                idx
            }
            IrExprKind::ArrayPop { .. } => {
                let elem = info.elem;
                let out = self.tmp_name("popv");
                let et = self.c_type(elem);
                pre.push(Self::line(depth, &format!("{} {} = 0;", et, out)));
                if is_dyn {
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "levy_dyn_pop(ctx, (unsigned char *)({}), &{}, (size_t){}u, {}, __FILE__, __LINE__);",
                            hptr, out, elem_size, mode
                        ),
                    ));
                } else {
                    pre.push(Self::line(depth, &format!("if ({} <= 0) levy_pop_empty_abort(__FILE__, __LINE__);", len_tmp)));
                    let len_size = match info.kind { ArrayLikeKind::Bounded { len_size, .. } => len_size, _ => 0 };
                    pre.push(Self::line(depth, &format!("int64_t levy_nlen = {} - 1;", len_tmp)));
                    pre.push(Self::line(depth, self.len_write_stmt(len_size, &format!("(unsigned char *){}", hptr), "levy_nlen", "").trim_end()));
                    pre.push(Self::line(depth, &format!("memcpy(&{}, (const unsigned char *)({}) + {} + (size_t)levy_nlen * (size_t){}u, sizeof {});", out, hptr, len_size, elem_size, out)));
                }
                if ty == IrType::Unit || ty == IrType::Never {
                    String::new()
                } else {
                    out
                }
            }
            IrExprKind::ArrayPopN { n, .. } | IrExprKind::ArrayTruncate { len: n, .. } => {
                let is_popn = matches!(kind, IrExprKind::ArrayPopN { .. });
                let nv = self.emit_expr(n, depth);
                pre.extend(nv.pre);
                let ntmp = self.tmp_name("nn");
                pre.push(Self::line(depth, &format!("int64_t {} = (int64_t)({});", ntmp, nv.code)));
                let newlen = self.tmp_name("nlen");
                if is_popn {
                    pre.push(Self::line(depth, &format!("if ({} < 0 || {} > {}) levy_bounds_abort(__FILE__, __LINE__);", ntmp, ntmp, len_tmp)));
                    pre.push(Self::line(depth, &format!("int64_t {} = {} - {};", newlen, len_tmp, ntmp)));
                } else {
                    pre.push(Self::line(depth, &format!("if ({} < 0 || {} > {}) levy_bounds_abort(__FILE__, __LINE__);", ntmp, ntmp, len_tmp)));
                    pre.push(Self::line(depth, &format!("int64_t {} = {};", newlen, ntmp)));
                }
                if is_dyn {
                    pre.push(Self::line(depth, &format!("levy_dyn_shrink(ctx, (unsigned char *)({}), (size_t){}u, {}, {}, __FILE__, __LINE__);", hptr, elem_size, mode, newlen)));
                } else if let ArrayLikeKind::Bounded { len_size, .. } = info.kind {
                    pre.push(Self::line(depth, self.len_write_stmt(len_size, &format!("(unsigned char *){}", hptr), &newlen, "").trim_end()));
                }
                String::new()
            }
            IrExprKind::ArrayClear { .. } => {
                if is_dyn {
                    pre.push(Self::line(depth, &format!("levy_dyn_clear(ctx, (unsigned char *)({}), (size_t){}u, {});", hptr, elem_size, mode)));
                } else if let ArrayLikeKind::Bounded { len_size, .. } = info.kind {
                    pre.push(Self::line(depth, self.len_write_stmt(len_size, &format!("(unsigned char *){}", hptr), "0", "").trim_end()));
                }
                String::new()
            }
            IrExprKind::ArrayReserve { cap: cexpr, .. } => {
                let cv = self.emit_expr(cexpr, depth);
                pre.extend(cv.pre);
                let ctmp = self.tmp_name("rcap");
                pre.push(Self::line(depth, &format!("int64_t {} = (int64_t)({});", ctmp, cv.code)));
                if is_dyn {
                    pre.push(Self::line(depth, &format!("levy_dyn_reserve(ctx, (unsigned char *)({}), (size_t){}u, {}, {}, __FILE__, __LINE__);", hptr, elem_size, ctmp, mode)));
                }
                String::new()
            }
            IrExprKind::ArrayCapacity { .. } => {
                let out = self.tmp_name("capv");
                pre.push(Self::line(depth, &format!("int64_t {} = (int64_t)({});", out, cap_expr)));
                out
            }
            IrExprKind::ArrayIsEmpty { .. } => {
                format!("({} == 0)", len_tmp)
            }
            _ => "0".to_string(),
        }
    }

    fn type_contains_dyn(&self, ty: IrType) -> bool {
        match ty {
            IrType::Ref(i) => self.prog.refs.get(i as usize).map(|r| self.type_contains_dyn(r.inner)).unwrap_or(false),
            IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                Some(IrAggKind::DynArray { .. }) => true,
                Some(IrAggKind::Array { elem, .. })
                | Some(IrAggKind::Bounded { elem, .. })
                | Some(IrAggKind::Slice { elem, .. }) => self.type_contains_dyn(*elem),
                Some(IrAggKind::Struct { fields, .. }) | Some(IrAggKind::Tuple { fields }) => {
                    fields.iter().any(|f| self.type_contains_dyn(f.ty))
                }
                Some(IrAggKind::Enum { variants, .. }) => variants
                    .iter()
                    .any(|v| v.fields.iter().any(|f| self.type_contains_dyn(f.ty))),
                Some(IrAggKind::Optional { inner, .. }) => self.type_contains_dyn(*inner),
                Some(IrAggKind::ErrorUnion { ok, err, .. }) => {
                    self.type_contains_dyn(*ok) || self.type_contains_dyn(*err)
                }
                Some(IrAggKind::Handle) | Some(IrAggKind::Pool { .. }) => false,
                None => false,
            },
            _ => false,
        }
    }

    fn emit_deep_copy_value(
        &mut self,
        ty: IrType,
        src_code: &str,
        stack: u32,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let sid = self.stack_expr(stack);
        match ty {
            IrType::Agg(i) => {
                let kind = self.prog.aggregates.get(i as usize).map(|a| a.kind.clone());
                let cname = self.c_type(ty);
                match kind {
                    Some(IrAggKind::DynArray { elem, elem_size, seq }) => {
                        let mode = Self::dyn_mode(seq);
                        if !self.type_contains_dyn(elem) {
                            let src_tmp = self.tmp_name("csrc");
                            pre.push(Self::line(depth, &format!("{} {} = ({}); (void){};", cname, src_tmp, src_code, src_tmp)));
                            let dst = self.tmp_name("cdst");
                            pre.push(Self::line(depth, &format!("{} {} = {{0}};", cname, dst)));
                            pre.push(Self::line(depth, &format!(
                                "levy_dyn_clone(ctx, (unsigned char *)&{}, (int64_t)({}), (const unsigned char *)&{}, (size_t){}u, {}, __FILE__, __LINE__);",
                                dst, sid, src_tmp, elem_size, mode
                            )));
                            return dst;
                        }
                        // Container of non-fixed elements: clone each element
                        // recursively so nested buffers remain independent.
                        let src_tmp = self.tmp_name("csrc");
                        pre.push(Self::line(depth, &format!("{} {} = ({});", cname, src_tmp, src_code)));
                        let slen = self.tmp_name("clen");
                        pre.push(Self::line(depth, &format!("int64_t {} = levy_read_i64((const unsigned char *)&{} + 8);", slen, src_tmp)));
                        let dst = self.tmp_name("cdst");
                        pre.push(Self::line(depth, &format!("{} {} = {{0}};", cname, dst)));
                        pre.push(Self::line(depth, &format!(
                            "levy_dyn_init(ctx, (unsigned char *)&{}, (size_t){}u, {}, {}, (int64_t)({}), __FILE__, __LINE__);",
                            dst, elem_size, slen, mode, sid
                        )));
                        pre.push(Self::line(depth, &format!("const unsigned char *levy_sd = (const unsigned char *)levy_read_cptr((const unsigned char *)&{} + 0);", src_tmp)));
                        pre.push(Self::line(depth, &format!("unsigned char *levy_dd = (unsigned char *)levy_read_cptr((const unsigned char *)&{} + 0);", dst)));
                        pre.push(Self::line(depth, &format!("(void)levy_sd; (void)levy_dd;")));
                        let i_tmp = self.tmp_name("ci");
                        pre.push(Self::line(depth, &format!("for (int64_t {} = 0; {} < {}; {}++) {{", i_tmp, i_tmp, slen, i_tmp)));
                        let ety = self.c_type(elem);
                        let etmp = self.tmp_name("cel");
                        pre.push(Self::line(depth + 1, &format!("{} {}; memcpy(&{}, levy_sd + (size_t){} * (size_t){}u, sizeof {});", ety, etmp, etmp, i_tmp, elem_size, etmp)));
                        let copied = self.emit_deep_copy_value(elem, &etmp, stack, depth + 1, pre);
                        let ctmp = self.tmp_name("cnew");
                        pre.push(Self::line(depth + 1, &format!("{} {} = {};", ety, ctmp, copied)));
                        pre.push(Self::line(depth + 1, &format!("memcpy(levy_dd + (size_t){} * (size_t){}u, &{}, sizeof {});", i_tmp, elem_size, ctmp, ctmp)));
                        pre.push(Self::line(depth + 1, &format!("(void){};", ctmp)));
                        pre.push(Self::line(depth, "}"));
                        pre.push(Self::line(depth, &format!("levy_write_i64((unsigned char *)&{} + 8, {});", dst, slen)));
                        return dst;
                    }
                    Some(IrAggKind::Struct { fields, .. }) | Some(IrAggKind::Tuple { fields }) => {
                        if !self.type_contains_dyn(ty) {
                            return src_code.to_string();
                        }
                        let src_tmp = self.tmp_name("csrc");
                        pre.push(Self::line(depth, &format!("{} {} = ({});", cname, src_tmp, src_code)));
                        let dst = self.tmp_name("cdst");
                        pre.push(Self::line(depth, &format!("{} {} = {};", cname, dst, src_tmp)));
                        for f in fields {
                            if !self.type_contains_dyn(f.ty) {
                                continue;
                            }
                            let fty = self.c_type(f.ty);
                            let fsrc = self.tmp_name("cfs");
                            pre.push(Self::line(depth, &format!("{} {}; memcpy(&{}, (const unsigned char *)&{} + {}, sizeof {});", fty, fsrc, fsrc, src_tmp, f.offset, fsrc)));
                            let fcp = self.emit_deep_copy_value(f.ty, &fsrc, stack, depth, pre);
                            let fnw = self.tmp_name("cfn");
                            pre.push(Self::line(depth, &format!("{} {} = {};", fty, fnw, fcp)));
                            pre.push(Self::line(depth, &format!("memcpy((unsigned char *)&{} + {}, &{}, sizeof {});", dst, f.offset, fnw, fnw)));
                            pre.push(Self::line(depth, &format!("(void){}; (void){};", fsrc, fnw)));
                        }
                        return dst;
                    }
                    Some(IrAggKind::Array { elem, elem_size, len }) => {
                        if !self.type_contains_dyn(elem) {
                            return src_code.to_string();
                        }
                        let src_tmp = self.tmp_name("csrc");
                        pre.push(Self::line(depth, &format!("{} {} = ({});", cname, src_tmp, src_code)));
                        let dst = self.tmp_name("cdst");
                        pre.push(Self::line(depth, &format!("{} {} = {{0}};", cname, dst)));
                        let ety = self.c_type(elem);
                        for idx in 0..len {
                            let etmp = self.tmp_name("cel");
                            pre.push(Self::line(depth, &format!("{} {}; memcpy(&{}, (const unsigned char *)&{} + {}, sizeof {});", ety, etmp, etmp, src_tmp, idx * elem_size, etmp)));
                            let copied = self.emit_deep_copy_value(elem, &etmp, stack, depth, pre);
                            let ctmp = self.tmp_name("cnew");
                            pre.push(Self::line(depth, &format!("{} {} = {};", ety, ctmp, copied)));
                            pre.push(Self::line(depth, &format!("memcpy((unsigned char *)&{} + {}, &{}, sizeof {});", dst, idx * elem_size, ctmp, ctmp)));
                            pre.push(Self::line(depth, &format!("(void){};", ctmp)));
                        }
                        return dst;
                    }
                    Some(IrAggKind::Bounded { elem, elem_size, len_size, .. }) => {
                        if !self.type_contains_dyn(elem) {
                            return src_code.to_string();
                        }
                        let src_tmp = self.tmp_name("csrc");
                        pre.push(Self::line(depth, &format!("{} {} = ({});", cname, src_tmp, src_code)));
                        let dst = self.tmp_name("cdst");
                        pre.push(Self::line(depth, &format!("{} {} = {};", cname, dst, src_tmp)));
                        let lread = self.read_len_expr(len_size, &format!("(const unsigned char *)&{}", src_tmp));
                        let lenv = self.tmp_name("clen");
                        pre.push(Self::line(depth, &format!("int64_t {} = (int64_t)({});", lenv, lread)));
                        let i_tmp = self.tmp_name("ci");
                        pre.push(Self::line(depth, &format!("for (int64_t {} = 0; {} < {}; {}++) {{", i_tmp, i_tmp, lenv, i_tmp)));
                        let ety = self.c_type(elem);
                        let etmp = self.tmp_name("cel");
                        pre.push(Self::line(depth + 1, &format!("{} {}; memcpy(&{}, (const unsigned char *)&{} + {} + (size_t){} * (size_t){}u, sizeof {});", ety, etmp, etmp, src_tmp, len_size, i_tmp, elem_size, etmp)));
                        let copied = self.emit_deep_copy_value(elem, &etmp, stack, depth + 1, pre);
                        let ctmp = self.tmp_name("cnew");
                        pre.push(Self::line(depth + 1, &format!("{} {} = {};", ety, ctmp, copied)));
                        pre.push(Self::line(depth + 1, &format!("memcpy((unsigned char *)&{} + {} + (size_t){} * (size_t){}u, &{}, sizeof {});", dst, len_size, i_tmp, elem_size, ctmp, ctmp)));
                        pre.push(Self::line(depth + 1, &format!("(void){};", ctmp)));
                        pre.push(Self::line(depth, "}"));
                        return dst;
                    }
                    // Slices are fat pointers: `copy(slice)` copies only the
                    // header and shares the backing memory (shallow).
                    Some(IrAggKind::Slice { .. }) => {
                        return src_code.to_string();
                    }
                    _ => return src_code.to_string(),
                }
            }
            IrType::SliceU8 => {
                // Shallow fat-pointer copy for byte slices as well.
                return src_code.to_string();
            }
            _ => src_code.to_string(),
        }
    }

    fn emit_copy_value(
        &mut self,
        expr: &IrExpr,
        stack: u32,
        ty: IrType,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let ev = self.emit_expr(expr, depth);
        pre.extend(ev.pre);
        self.emit_deep_copy_value(ty, &ev.code, stack, depth, pre)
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
            IrPlace::Deref { base, ty } => {
                let bv = self.emit_expr(base, depth);
                pre.extend(bv.pre);
                (format!("((void *)({}))", bv.code), *ty)
            }
            IrPlace::Global { def_id, ty } => {
                let field = self.global_field(*def_id).unwrap_or("_unused").to_string();
                (
                    format!("((void *)(&(((levy_globals *)ctx->globals)->{})))", field),
                    *ty,
                )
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
            IrPlace::PoolIndex { pool, handle, elem_size, ty } => {
                let hdr = self.emit_header_ptr(pool, depth, pre);
                let hv = self.emit_expr(handle, depth);
                pre.extend(hv.pre);
                let hty = self.c_type(handle.ty);
                let htmp = self.tmp_name("phidx");
                pre.push(Self::line(
                    depth,
                    &format!("{hty} {htmp} = {};", hv.code),
                ));
                pre.push(Self::line(depth, &format!("(void){htmp};")));
                let ptr = self.tmp_name("pelem");
                pre.push(Self::line(
                    depth,
                    &format!(
                        "void *{} = levy_pool_index_checked((unsigned char *)({}), (const unsigned char *)&{}, (size_t){}u, __FILE__, __LINE__);",
                        ptr, hdr, htmp, elem_size
                    ),
                ));
                (format!("((void *)({}))", ptr), *ty)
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
            ArrayLikeKind::DynArray { .. } => {
                let data = self.tmp_name("data");
                let len = self.tmp_name("len");
                pre.push(Self::line(
                    depth,
                    &format!("void *{} = levy_read_cptr((const unsigned char *)({}) + 0);", data, bp),
                ));
                pre.push(Self::line(
                    depth,
                    &format!("int64_t {} = levy_read_i64((const unsigned char *)({}) + 8);", len, bp),
                ));
                (data, len)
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
        if let Some((inner, _)) = self.ref_inner(base.ty) {
            let info = array_like_info(&self.prog.aggregates, inner)?;
            let ev = self.emit_expr(base, depth);
            pre.extend(ev.pre);
            let p = self.tmp_name("rp");
            pre.push(Self::line(depth, &format!("void *{} = (void *)({});", p, ev.code)));
            let (data, len) = self.base_parts_from_ptr(&p, inner, info, depth, pre);
            return Some((data, len, info));
        }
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
        if let Some((inner, _)) = self.ref_inner(e.ty) {
            let ev = self.emit_expr(e, depth);
            pre.extend(ev.pre);
            return (format!("((void *)({}))", ev.code), inner);
        }
        match &e.kind {
            IrExprKind::Local(id) => {
                let name = self.local_c_name(*id);
                (format!("(&{})", name), e.ty)
            }
            IrExprKind::Global { def_id } => {
                if let Some(field) = self.global_field(*def_id).map(|s| s.to_string()) {
                    (format!("(&(((levy_globals *)ctx->globals)->{}))", field), e.ty)
                } else {
                    let tmp = self.tmp_name("st");
                    let z = self.zero_value(e.ty);
                    pre.push(Self::line(depth, &format!("{} {} = {};", self.c_type(e.ty), tmp, z)));
                    pre.push(Self::line(depth, &format!("(void){};", tmp)));
                    (format!("(&{})", tmp), e.ty)
                }
            }
            IrExprKind::PlaceRead(place) => self.emit_place_ptr(place, depth, pre),
            IrExprKind::Deref { expr } => {
                let ev = self.emit_expr(expr, depth);
                pre.extend(ev.pre);
                (format!("((void *)({}))", ev.code), e.ty)
            }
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
            IrPattern::Some(inner) => {
                let (it, po, niche) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::Optional { inner, payload_offset, niche, .. }) => (*inner, *payload_offset, *niche),
                        _ => (IrType::Unit, 8, false),
                    },
                    _ => (IrType::Unit, 8, false),
                };
                let tag = if niche {
                    format!("(levy_read_u32({ptr} + 12) != 0)")
                } else {
                    format!("levy_read_u8({ptr}) == 1")
                };
                let ic = self.pat_cond(inner, base, it, off + po);
                format!("({tag} && {ic})")
            }
            IrPattern::Null => {
                let niche = match ty {
                    IrType::Agg(i) => matches!(
                        self.prog.aggregates.get(i as usize).map(|a| &a.kind),
                        Some(IrAggKind::Optional { niche: true, .. })
                    ),
                    _ => false,
                };
                if niche {
                    format!("(levy_read_u32({ptr} + 12) == 0)")
                } else {
                    format!("(levy_read_u8({ptr}) == 0)")
                }
            }
            IrPattern::Ok(inner) => {
                let (it, po) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::ErrorUnion { ok, payload_offset, .. }) => (*ok, *payload_offset),
                        _ => (IrType::Unit, 8),
                    },
                    _ => (IrType::Unit, 8),
                };
                let tag = format!("levy_read_u8({ptr}) == 1");
                let ic = self.pat_cond(inner, base, it, off + po);
                format!("({tag} && {ic})")
            }
            IrPattern::Err(inner) => {
                let (et, po) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::ErrorUnion { err, payload_offset, .. }) => (*err, *payload_offset),
                        _ => (IrType::Unit, 8),
                    },
                    _ => (IrType::Unit, 8),
                };
                let tag = format!("levy_read_u8({ptr}) == 0");
                let ic = self.pat_cond(inner, base, et, off + po);
                format!("({tag} && {ic})")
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
            IrPattern::Some(inner) => {
                let (it, po) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::Optional { inner, payload_offset, .. }) => (*inner, *payload_offset),
                        _ => (IrType::Unit, 8),
                    },
                    _ => (IrType::Unit, 8),
                };
                self.emit_pattern_binds(inner, base, it, off + po, depth, pre);
            }
            IrPattern::Ok(inner) => {
                let (it, po) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::ErrorUnion { ok, payload_offset, .. }) => (*ok, *payload_offset),
                        _ => (IrType::Unit, 8),
                    },
                    _ => (IrType::Unit, 8),
                };
                self.emit_pattern_binds(inner, base, it, off + po, depth, pre);
            }
            IrPattern::Err(inner) => {
                let (et, po) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::ErrorUnion { err, payload_offset, .. }) => (*err, *payload_offset),
                        _ => (IrType::Unit, 8),
                    },
                    _ => (IrType::Unit, 8),
                };
                self.emit_pattern_binds(inner, base, et, off + po, depth, pre);
            }
            IrPattern::Or(ps) => {
                if let Some(p) = ps.first() {
                    self.emit_pattern_binds(p, base, ty, off, depth, pre);
                }
            }
            IrPattern::Null | IrPattern::Wildcard | IrPattern::Bool(_)
            | IrPattern::IntRange { .. } | IrPattern::Str(_) => {}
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
        let offsets: Vec<Option<u64>>;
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
            Some(IrAggKind::Slice { .. })
            | Some(IrAggKind::DynArray { .. })
            | Some(IrAggKind::Optional { .. })
            | Some(IrAggKind::ErrorUnion { .. })
            | Some(IrAggKind::Handle)
            | Some(IrAggKind::Pool { .. })
            | None => {
                offsets = Vec::new();
            }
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

    fn globals_struct_def(&self) -> String {
        let mut s = String::new();
        s.push_str("typedef struct {\n");
        let mut any = false;
        for g in &self.prog.globals {
            if g.ty == IrType::Unit || g.ty == IrType::Never {
                continue;
            }
            s.push_str(&format!("    {} {};\n", self.c_type(g.ty), g.c_field));
            any = true;
        }
        if !any {
            s.push_str("    unsigned char _unused;\n");
        }
        s.push_str("} levy_globals;\n\n");
        s
    }

    fn thread_arg_structs(&self) -> String {
        let mut s = String::new();
        let any_thread = self.prog.functions.iter().any(|f| f.is_thread && !f.params.is_empty());
        if any_thread {
            s.push_str("typedef struct { unsigned char *data; size_t len; } levy_tharg_blob;\n");
        }
        for f in &self.prog.functions {
            if !f.is_thread || f.params.is_empty() {
                continue;
            }
            s.push_str(&format!("typedef struct {{\n"));
            for (i, p) in f.params.iter().enumerate() {
                if self.type_contains_dyn(p.ty) {
                    s.push_str(&format!("    levy_tharg_blob a{};\n", i));
                } else {
                    let cty = if p.ty == IrType::Unit || p.ty == IrType::Never {
                        "unsigned char".to_string()
                    } else {
                        self.c_type(p.ty)
                    };
                    s.push_str(&format!("    {} a{};\n", cty, i));
                }
            }
            s.push_str(&format!("}} levy_thargs_{};\n", f.def_id));
        }
        if !s.is_empty() {
            s.push('\n');
        }
        s
    }

    fn emit_thread_trampoline_prototypes(&mut self) {
        let mut sigs = Vec::new();
        for f in &self.prog.functions {
            if f.is_thread {
                sigs.push(format!("static void levy_tramp_{}(levy_ctx *ctx);\n", f.def_id));
            }
        }
        for line in sigs {
            self.out.push_str(&line);
        }
    }

    fn emit_thread_trampolines(&mut self) {
        let funcs = self.prog.functions.clone();
        let gstack = self.globals_stack_id();
        for f in &funcs {
            if !f.is_thread {
                continue;
            }
            self.tmp = 0;
            self.out.push_str(&format!("static void levy_tramp_{}(levy_ctx *ctx) {{\n", f.def_id));
            let globals = self.thread_dyn_globals(f);
            if !globals.is_empty() {
                self.out.push_str("    levy_globals *levy_wg = (levy_globals *)ctx->globals;\n");
                self.out.push_str("    const unsigned char *levy_gp = (const unsigned char *)ctx->thread_globals_blob;\n");
                for (hid, field, _) in globals {
                    self.out.push_str(&format!(
                        "    levy_flat_unpack_{}(ctx, (unsigned char *)&levy_wg->{}, &levy_gp, (int64_t){}u);\n",
                        hid, field, gstack
                    ));
                }
            }
            if f.params.is_empty() {
                self.out.push_str(&format!("    {}(ctx);\n", f.c_name));
            } else {
                self.out.push_str(&format!(
                    "    levy_thargs_{} *args = (levy_thargs_{} *)ctx->thread_arg;\n",
                    f.def_id, f.def_id
                ));
                let mut args = vec!["ctx".to_string()];
                for (i, p) in f.params.iter().enumerate() {
                    if self.type_contains_dyn(p.ty) {
                        let hid = self.flat_id(p.ty);
                        let cty = self.c_type(p.ty);
                        self.out.push_str(&format!("    {} levy_arg_{};\n", cty, i));
                        self.out.push_str(&format!("    memset(&levy_arg_{}, 0, sizeof levy_arg_{});\n", i, i));
                        self.out.push_str(&format!(
                            "    const unsigned char *levy_argcur_{} = (const unsigned char *)args->a{}.data;\n",
                            i, i
                        ));
                        if let Some(hid) = hid {
                            self.out.push_str(&format!(
                                "    levy_flat_unpack_{}(ctx, &levy_arg_{}, &levy_argcur_{}, (int64_t){}u);\n",
                                hid, i, i, gstack
                            ));
                        }
                        self.out.push_str(&format!("    free(args->a{}.data); args->a{}.data = NULL;\n", i, i));
                        args.push(format!("levy_arg_{}", i));
                    } else {
                        args.push(format!("args->a{}", i));
                    }
                }
                self.out.push_str(&format!("    {}({});\n", f.c_name, args.join(", ")));
            }
            self.out.push_str("}\n\n");
        }
    }

    fn emit_globals_init(&mut self) {
        let globals = self.prog.globals.clone();
        self.tmp = 0;
        self.cur_ret = IrType::Unit;
        self.cur_target_id = 0;
        self.in_cleanup = 0;
        self.defer_scopes.clear();
        self.defer_scopes.push(Vec::new());
        let mut lines: Vec<String> = Vec::new();
        lines.push("    levy_globals *levy_g = (levy_globals *)calloc(1, sizeof(levy_globals));\n".to_string());
        lines.push("    if (!levy_g) { fputs(\"levy runtime error: failed to initialize globals\\n\", stderr); exit(1); }\n".to_string());
        lines.push("    ctx->globals = levy_g;\n".to_string());
        lines.push("    (void)ctx;\n".to_string());
        for g in &globals {
            if g.ty == IrType::Unit || g.ty == IrType::Never {
                if let Some(init) = &g.init {
                    let ev = self.emit_expr(init, 1);
                    lines.extend(ev.pre);
                    if !ev.code.is_empty() {
                        lines.push(Self::line(1, &format!("(void)({});", ev.code)));
                    }
                }
                continue;
            }
            if let Some(init) = &g.init {
                let ev = self.emit_expr(init, 1);
                lines.extend(ev.pre);
                let val = self.convert_code(g.ty, init.ty, &ev.code);
                lines.push(Self::line(1, &format!("levy_g->{} = {};", g.c_field, val)));
            } else {
                let z = self.zero_value(g.ty);
                lines.push(Self::line(1, &format!("levy_g->{} = {};", g.c_field, z)));
            }
        }
        lines.push("    (void)levy_g;\n".to_string());
        self.out.push_str("static void levy_globals_init(levy_ctx *ctx) {\n");
        for l in lines {
            self.out.push_str(&l);
        }
        self.out.push_str("}\n\n");
    }

    fn global_field(&self, def_id: u32) -> Option<&str> {
        self.prog
            .globals
            .iter()
            .find(|g| g.def_id == def_id)
            .map(|g| g.c_field.as_str())
    }

    fn emit_queue_pair(
        &mut self,
        ty: IrType,
        qvar: &str,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let cname = self.c_type(ty);
        let tmp = self.tmp_name("qpair");
        pre.push(Self::line(depth, &format!("{} {} = {{0}};", cname, tmp)));
        let (offsets, n) = match ty {
            IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| a.kind.clone()) {
                Some(IrAggKind::Tuple { fields }) => {
                    (fields.iter().map(|f| f.offset).collect::<Vec<_>>(), 2usize)
                }
                _ => (vec![0u64, 8], 2usize),
            },
            _ => (vec![0u64, 8], 2usize),
        };
        for i in 0..n.min(offsets.len()) {
            pre.push(Self::line(
                depth,
                &format!(
                    "memcpy((unsigned char *)&{} + {}, &{}, sizeof {});",
                    tmp, offsets[i], qvar, qvar
                ),
            ));
        }
        pre.push(Self::line(depth, &format!("(void){};", tmp)));
        tmp
    }

    fn collect_flat_helpers(&mut self) {
        let mut seeds: Vec<IrType> = Vec::new();
        for qt in &self.prog.queue_types {
            seeds.push(qt.elem);
        }
        for f in &self.prog.functions {
            if !f.is_thread { continue; }
            for p in &f.params {
                seeds.push(p.ty);
            }
            for &d in &f.used_globals {
                if let Some(g) = self.prog.globals.iter().find(|g| g.def_id == d) {
                    if g.mutable {
                        seeds.push(g.ty);
                    }
                }
            }
        }
        for ty in seeds {
            self.collect_flat_ty(ty);
        }
    }

    fn collect_flat_ty(&mut self, ty: IrType) {
        if !self.type_contains_dyn(ty) {
            return;
        }
        if self.flat_ids.contains_key(&ty) {
            return;
        }
        let id = self.flat_order.len();
        self.flat_ids.insert(ty, id);
        self.flat_order.push(ty);
    }

    fn flat_id(&self, ty: IrType) -> Option<usize> {
        self.flat_ids.get(&ty).copied()
    }

    fn flat_helpers(&self) -> String {
        if self.flat_order.is_empty() {
            return String::new();
        }
        let mut s = String::new();
        for (i, ty) in self.flat_order.iter().enumerate() {
            let _ = ty;
            s.push_str(&format!(
                "static inline size_t levy_flat_size_{i}(const void *v);\nstatic inline unsigned char *levy_flat_pack_{i}(const void *v, unsigned char *out);\nstatic inline void levy_flat_unpack_{i}(levy_ctx *ctx, void *v, const unsigned char **pp, int64_t levy_stack);\n"
            ));
        }
        s.push('\n');
        for (i, ty) in self.flat_order.iter().enumerate() {
            let mut vc = 0u32;
            s.push_str(&format!("static inline size_t levy_flat_size_{i}(const void *v) {{\n"));
            s.push_str("    const unsigned char *levy_p = (const unsigned char *)v;\n    size_t levy_n = 0u;\n    (void)levy_p;\n");
            self.flat_emit_size(*ty, "levy_p", &mut s, &mut vc, 1);
            s.push_str("    return levy_n;\n}\n");
            let mut vc = 0u32;
            s.push_str(&format!("static inline unsigned char *levy_flat_pack_{i}(const void *v, unsigned char *out) {{\n"));
            s.push_str("    const unsigned char *levy_p = (const unsigned char *)v;\n    unsigned char *levy_q = out;\n    (void)levy_p; (void)levy_q;\n");
            self.flat_emit_pack(*ty, "levy_p", &mut s, &mut vc, 1);
            s.push_str("    return levy_q;\n}\n");
            let mut vc = 0u32;
            s.push_str(&format!("static inline void levy_flat_unpack_{i}(levy_ctx *ctx, void *v, const unsigned char **pp, int64_t levy_stack) {{\n"));
            s.push_str("    unsigned char *levy_dst = (unsigned char *)v;\n    const unsigned char *levy_src = *pp;\n    (void)levy_dst; (void)levy_src; (void)ctx; (void)levy_stack;\n");
            self.flat_emit_unpack(*ty, "levy_dst", &mut s, &mut vc, 1);
            s.push_str("    *pp = levy_src;\n}\n\n");
        }
        s
    }

    fn flat_emit_size(&self, ty: IrType, ptr: &str, out: &mut String, vc: &mut u32, ind: usize) {
        let pad = "    ".repeat(ind);
        if !self.type_contains_dyn(ty) {
            if ty == IrType::Unit || ty == IrType::Never {
                return;
            }
            let ct = self.c_type(ty);
            out.push_str(&format!("{pad}levy_n += sizeof({ct});\n"));
            return;
        }
        match ty {
            IrType::Agg(i) => {
                let kind = self.prog.aggregates.get(i as usize).map(|a| a.kind.clone());
                match kind {
                    Some(IrAggKind::Struct { fields, .. }) | Some(IrAggKind::Tuple { fields }) => {
                        for f in &fields {
                            if f.ty == IrType::Unit || f.ty == IrType::Never { continue; }
                            let p = format!("(({ptr}) + {})", f.offset);
                            self.flat_emit_size(f.ty, &p, out, vc, ind);
                        }
                    }
                    Some(IrAggKind::Array { elem, elem_size, len }) => {
                        for n in 0..len {
                            let p = format!("(({ptr}) + (size_t){}u)", n * elem_size);
                            self.flat_emit_size(elem, &p, out, vc, ind);
                        }
                    }
                    Some(IrAggKind::Bounded { elem, elem_size, len_size, .. }) => {
                        if !self.type_contains_dyn(elem) {
                            let ct = self.c_type(ty);
                            out.push_str(&format!("{pad}levy_n += sizeof({ct});\n"));
                        } else {
                            let id = *vc; *vc += 1;
                            let lptr = format!("(const unsigned char *)({ptr})");
                            let lread = self.read_len_expr(len_size, &lptr);
                            out.push_str(&format!("{pad}{{\n{pad}    levy_n += {}u;\n{pad}    int64_t levy_len{id} = (int64_t)({lread});\n{pad}    for (int64_t levy_i{id} = 0; levy_i{id} < levy_len{id}; levy_i{id}++) {{\n", len_size));
                            let ep = format!("(({ptr}) + {}u + (size_t)levy_i{id} * (size_t){}u)", len_size, elem_size);
                            self.flat_emit_size(elem, &ep, out, vc, ind + 2);
                            out.push_str(&format!("{pad}    }}\n{pad}}}\n"));
                        }
                    }
                    Some(IrAggKind::DynArray { elem, elem_size, .. }) => {
                        let id = *vc; *vc += 1;
                        out.push_str(&format!("{pad}{{\n{pad}    int64_t levy_len{id} = levy_read_i64((const unsigned char *)({ptr}) + 8);\n{pad}    levy_n += 8u;\n{pad}    const unsigned char *levy_data{id} = (const unsigned char *)levy_read_cptr((const unsigned char *)({ptr}) + 0);\n{pad}    (void)levy_data{id};\n{pad}    for (int64_t levy_i{id} = 0; levy_i{id} < levy_len{id}; levy_i{id}++) {{\n"));
                        if !self.type_contains_dyn(elem) {
                            let ct = self.c_type(elem);
                            out.push_str(&format!("{pad}        levy_n += sizeof({ct});\n"));
                        } else {
                            let ep = format!("(levy_data{id} + (size_t)levy_i{id} * (size_t){}u)", elem_size);
                            self.flat_emit_size(elem, &ep, out, vc, ind + 2);
                        }
                        out.push_str(&format!("{pad}    }}\n{pad}}}\n"));
                    }
                    Some(IrAggKind::Optional { inner, payload_offset, .. }) => {
                        out.push_str(&format!("{pad}levy_n += 1u;\n{pad}if (levy_read_u8((const unsigned char *)({ptr})) == 1) {{\n"));
                        let p = format!("(({ptr}) + {payload_offset})");
                        self.flat_emit_size(inner, &p, out, vc, ind + 1);
                        out.push_str(&format!("{pad}}}\n"));
                    }
                    Some(IrAggKind::ErrorUnion { ok, err, payload_offset, .. }) => {
                        out.push_str(&format!("{pad}levy_n += 1u;\n{pad}if (levy_read_u8((const unsigned char *)({ptr})) == 1) {{\n"));
                        let p = format!("(({ptr}) + {payload_offset})");
                        self.flat_emit_size(ok, &p, out, vc, ind + 1);
                        out.push_str(&format!("{pad}}} else {{\n"));
                        self.flat_emit_size(err, &p, out, vc, ind + 1);
                        out.push_str(&format!("{pad}}}\n"));
                    }
                    Some(IrAggKind::Enum { variants, tag_size, .. }) => {
                        let id = *vc; *vc += 1;
                        let read = if tag_size == 1 { "levy_read_u8" } else { "levy_read_u16" };
                        out.push_str(&format!("{pad}{{\n{pad}    unsigned int levy_tag{id} = (unsigned int){read}((const unsigned char *)({ptr}));\n{pad}    levy_n += {}u;\n{pad}    switch (levy_tag{id}) {{\n", tag_size));
                        for (vi, v) in variants.iter().enumerate() {
                            out.push_str(&format!("{pad}    case {vi}u:\n"));
                            for f in &v.fields {
                                if f.ty == IrType::Unit || f.ty == IrType::Never { continue; }
                                let p = format!("(({ptr}) + {})", f.offset);
                                self.flat_emit_size(f.ty, &p, out, vc, ind + 2);
                            }
                            out.push_str(&format!("{pad}        break;\n"));
                        }
                        out.push_str(&format!("{pad}    default: break;\n{pad}    }}\n{pad}}}\n"));
                    }
                    _ => {
                        let ct = self.c_type(ty);
                        out.push_str(&format!("{pad}levy_n += sizeof({ct});\n"));
                    }
                }
            }
            _ => {
                let ct = self.c_type(ty);
                out.push_str(&format!("{pad}levy_n += sizeof({ct});\n"));
            }
        }
    }

    fn flat_emit_pack(&self, ty: IrType, ptr: &str, out: &mut String, vc: &mut u32, ind: usize) {
        let pad = "    ".repeat(ind);
        if !self.type_contains_dyn(ty) {
            if ty == IrType::Unit || ty == IrType::Never { return; }
            let ct = self.c_type(ty);
            out.push_str(&format!("{pad}memcpy(levy_q, (const unsigned char *)({ptr}), sizeof({ct}));\n{pad}levy_q += sizeof({ct});\n"));
            return;
        }
        match ty {
            IrType::Agg(i) => {
                let kind = self.prog.aggregates.get(i as usize).map(|a| a.kind.clone());
                match kind {
                    Some(IrAggKind::Struct { fields, .. }) | Some(IrAggKind::Tuple { fields }) => {
                        for f in &fields {
                            if f.ty == IrType::Unit || f.ty == IrType::Never { continue; }
                            let p = format!("(({ptr}) + {})", f.offset);
                            self.flat_emit_pack(f.ty, &p, out, vc, ind);
                        }
                    }
                    Some(IrAggKind::Array { elem, elem_size, len }) => {
                        if !self.type_contains_dyn(elem) {
                            let ct = self.c_type(ty);
                            out.push_str(&format!("{pad}memcpy(levy_q, (const unsigned char *)({ptr}), sizeof({ct}));\n{pad}levy_q += sizeof({ct});\n"));
                        } else {
                            for n in 0..len {
                                let p = format!("(({ptr}) + (size_t){}u)", n * elem_size);
                                self.flat_emit_pack(elem, &p, out, vc, ind);
                            }
                        }
                    }
                    Some(IrAggKind::Bounded { elem, elem_size, len_size, .. }) => {
                        if !self.type_contains_dyn(elem) {
                            let ct = self.c_type(ty);
                            out.push_str(&format!("{pad}memcpy(levy_q, (const unsigned char *)({ptr}), sizeof({ct}));\n{pad}levy_q += sizeof({ct});\n"));
                        } else {
                            let id = *vc; *vc += 1;
                            let lptr = format!("(const unsigned char *)({ptr})");
                            let lread = self.read_len_expr(len_size, &lptr);
                            out.push_str(&format!("{pad}{{\n{pad}    memcpy(levy_q, (const unsigned char *)({ptr}), {}u); levy_q += {}u;\n{pad}    int64_t levy_len{id} = (int64_t)({lread});\n{pad}    for (int64_t levy_i{id} = 0; levy_i{id} < levy_len{id}; levy_i{id}++) {{\n", len_size, len_size));
                            let ep = format!("(({ptr}) + {}u + (size_t)levy_i{id} * (size_t){}u)", len_size, elem_size);
                            self.flat_emit_pack(elem, &ep, out, vc, ind + 2);
                            out.push_str(&format!("{pad}    }}\n{pad}}}\n"));
                        }
                    }
                    Some(IrAggKind::DynArray { elem, elem_size, .. }) => {
                        let id = *vc; *vc += 1;
                        out.push_str(&format!("{pad}{{\n{pad}    int64_t levy_len{id} = levy_read_i64((const unsigned char *)({ptr}) + 8);\n{pad}    memcpy(levy_q, (const unsigned char *)({ptr}) + 8, 8u); levy_q += 8u;\n{pad}    const unsigned char *levy_data{id} = (const unsigned char *)levy_read_cptr((const unsigned char *)({ptr}) + 0);\n{pad}    if (levy_len{id} > 0) {{\n"));
                        if !self.type_contains_dyn(elem) {
                            let ct = self.c_type(elem);
                            out.push_str(&format!("{pad}        memcpy(levy_q, levy_data{id}, (size_t)levy_len{id} * sizeof({ct}));\n{pad}        levy_q += (size_t)levy_len{id} * sizeof({ct});\n"));
                        } else {
                            out.push_str(&format!("{pad}        for (int64_t levy_i{id} = 0; levy_i{id} < levy_len{id}; levy_i{id}++) {{\n"));
                            let ep = format!("(levy_data{id} + (size_t)levy_i{id} * (size_t){}u)", elem_size);
                            self.flat_emit_pack(elem, &ep, out, vc, ind + 3);
                            out.push_str(&format!("{pad}        }}\n"));
                        }
                        out.push_str(&format!("{pad}    }}\n{pad}}}\n"));
                    }
                    Some(IrAggKind::Optional { inner, payload_offset, .. }) => {
                        out.push_str(&format!("{pad}*levy_q++ = levy_read_u8((const unsigned char *)({ptr}));\n{pad}if (levy_read_u8((const unsigned char *)({ptr})) == 1) {{\n"));
                        let p = format!("(({ptr}) + {payload_offset})");
                        self.flat_emit_pack(inner, &p, out, vc, ind + 1);
                        out.push_str(&format!("{pad}}}\n"));
                    }
                    Some(IrAggKind::ErrorUnion { ok, err, payload_offset, .. }) => {
                        out.push_str(&format!("{pad}*levy_q++ = levy_read_u8((const unsigned char *)({ptr}));\n{pad}if (levy_read_u8((const unsigned char *)({ptr})) == 1) {{\n"));
                        let p = format!("(({ptr}) + {payload_offset})");
                        self.flat_emit_pack(ok, &p, out, vc, ind + 1);
                        out.push_str(&format!("{pad}}} else {{\n"));
                        self.flat_emit_pack(err, &p, out, vc, ind + 1);
                        out.push_str(&format!("{pad}}}\n"));
                    }
                    Some(IrAggKind::Enum { variants, tag_size, .. }) => {
                        let id = *vc; *vc += 1;
                        let read = if tag_size == 1 { "levy_read_u8" } else { "levy_read_u16" };
                        out.push_str(&format!("{pad}{{\n{pad}    unsigned int levy_tag{id} = (unsigned int){read}((const unsigned char *)({ptr}));\n{pad}    memcpy(levy_q, (const unsigned char *)({ptr}), {}u); levy_q += {}u;\n{pad}    switch (levy_tag{id}) {{\n", tag_size, tag_size));
                        for (vi, v) in variants.iter().enumerate() {
                            out.push_str(&format!("{pad}    case {vi}u:\n"));
                            for f in &v.fields {
                                if f.ty == IrType::Unit || f.ty == IrType::Never { continue; }
                                let p = format!("(({ptr}) + {})", f.offset);
                                self.flat_emit_pack(f.ty, &p, out, vc, ind + 2);
                            }
                            out.push_str(&format!("{pad}        break;\n"));
                        }
                        out.push_str(&format!("{pad}    default: break;\n{pad}    }}\n{pad}}}\n"));
                    }
                    _ => {
                        let ct = self.c_type(ty);
                        out.push_str(&format!("{pad}memcpy(levy_q, (const unsigned char *)({ptr}), sizeof({ct})); levy_q += sizeof({ct});\n"));
                    }
                }
            }
            _ => {
                let ct = self.c_type(ty);
                out.push_str(&format!("{pad}memcpy(levy_q, (const unsigned char *)({ptr}), sizeof({ct})); levy_q += sizeof({ct});\n"));
            }
        }
    }

    fn flat_emit_unpack(&self, ty: IrType, dst: &str, out: &mut String, vc: &mut u32, ind: usize) {
        let pad = "    ".repeat(ind);
        if !self.type_contains_dyn(ty) {
            if ty == IrType::Unit || ty == IrType::Never { return; }
            let ct = self.c_type(ty);
            out.push_str(&format!("{pad}memcpy(({dst}), levy_src, sizeof({ct}));\n{pad}levy_src += sizeof({ct});\n"));
            return;
        }
        match ty {
            IrType::Agg(i) => {
                let kind = self.prog.aggregates.get(i as usize).map(|a| a.kind.clone());
                match kind {
                    Some(IrAggKind::Struct { fields, .. }) | Some(IrAggKind::Tuple { fields }) => {
                        for f in &fields {
                            if f.ty == IrType::Unit || f.ty == IrType::Never { continue; }
                            let d = format!("(({dst}) + {})", f.offset);
                            self.flat_emit_unpack(f.ty, &d, out, vc, ind);
                        }
                    }
                    Some(IrAggKind::Array { elem, elem_size, len }) => {
                        if !self.type_contains_dyn(elem) {
                            let ct = self.c_type(ty);
                            out.push_str(&format!("{pad}memcpy(({dst}), levy_src, sizeof({ct}));\n{pad}levy_src += sizeof({ct});\n"));
                        } else {
                            for n in 0..len {
                                let d = format!("(({dst}) + (size_t){}u)", n * elem_size);
                                self.flat_emit_unpack(elem, &d, out, vc, ind);
                            }
                        }
                    }
                    Some(IrAggKind::Bounded { elem, elem_size, len_size, .. }) => {
                        if !self.type_contains_dyn(elem) {
                            let ct = self.c_type(ty);
                            out.push_str(&format!("{pad}memcpy(({dst}), levy_src, sizeof({ct}));\n{pad}levy_src += sizeof({ct});\n"));
                        } else {
                            let id = *vc; *vc += 1;
                            let dptr = format!("(const unsigned char *)({dst})");
                            let lread = self.read_len_expr(len_size, &dptr);
                            out.push_str(&format!("{pad}{{\n{pad}    memcpy(({dst}), levy_src, {}u); levy_src += {}u;\n{pad}    int64_t levy_len{id} = (int64_t)({lread});\n{pad}    for (int64_t levy_i{id} = 0; levy_i{id} < levy_len{id}; levy_i{id}++) {{\n", len_size, len_size));
                            let ed = format!("(({dst}) + {}u + (size_t)levy_i{id} * (size_t){}u)", len_size, elem_size);
                            self.flat_emit_unpack(elem, &ed, out, vc, ind + 2);
                            out.push_str(&format!("{pad}    }}\n{pad}}}\n"));
                        }
                    }
                    Some(IrAggKind::DynArray { elem, elem_size, seq }) => {
                        let id = *vc; *vc += 1;
                        let mode = Self::dyn_mode(seq);
                        out.push_str(&format!("{pad}{{\n{pad}    int64_t levy_len{id} = levy_read_i64(levy_src);\n{pad}    levy_src += 8u;\n{pad}    levy_dyn_init(ctx, (unsigned char *)({dst}), (size_t){}u, levy_len{id}, {}, levy_stack, __FILE__, __LINE__);\n{pad}    unsigned char *levy_data{id} = (unsigned char *)levy_read_cptr((unsigned char *)({dst}) + 0);\n{pad}    if (levy_len{id} > 0) {{\n", elem_size, mode));
                        if !self.type_contains_dyn(elem) {
                            let ct = self.c_type(elem);
                            out.push_str(&format!("{pad}        memcpy(levy_data{id}, levy_src, (size_t)levy_len{id} * sizeof({ct}));\n{pad}        levy_src += (size_t)levy_len{id} * sizeof({ct});\n"));
                        } else {
                            out.push_str(&format!("{pad}        for (int64_t levy_i{id} = 0; levy_i{id} < levy_len{id}; levy_i{id}++) {{\n"));
                            let ed = format!("(levy_data{id} + (size_t)levy_i{id} * (size_t){}u)", elem_size);
                            self.flat_emit_unpack(elem, &ed, out, vc, ind + 3);
                            out.push_str(&format!("{pad}        }}\n"));
                        }
                        out.push_str(&format!("{pad}    }}\n{pad}    levy_write_i64((unsigned char *)({dst}) + 8, levy_len{id});\n{pad}}}\n"));
                    }
                    Some(IrAggKind::Optional { inner, payload_offset, .. }) => {
                        out.push_str(&format!("{pad}{{\n{pad}    uint8_t levy_tag = *levy_src++;\n{pad}    levy_write_u8((unsigned char *)({dst}), levy_tag);\n{pad}    if (levy_tag == 1) {{\n"));
                        let d = format!("(({dst}) + {payload_offset})");
                        self.flat_emit_unpack(inner, &d, out, vc, ind + 2);
                        out.push_str(&format!("{pad}    }}\n{pad}}}\n"));
                    }
                    Some(IrAggKind::ErrorUnion { ok, err, payload_offset, .. }) => {
                        out.push_str(&format!("{pad}{{\n{pad}    uint8_t levy_tag = *levy_src++;\n{pad}    levy_write_u8((unsigned char *)({dst}), levy_tag);\n{pad}    if (levy_tag == 1) {{\n"));
                        let d = format!("(({dst}) + {payload_offset})");
                        self.flat_emit_unpack(ok, &d, out, vc, ind + 2);
                        out.push_str(&format!("{pad}    }} else {{\n"));
                        self.flat_emit_unpack(err, &d, out, vc, ind + 2);
                        out.push_str(&format!("{pad}    }}\n{pad}}}\n"));
                    }
                    Some(IrAggKind::Enum { variants, tag_size, .. }) => {
                        let id = *vc; *vc += 1;
                        let read = if tag_size == 1 { "levy_read_u8" } else { "levy_read_u16" };
                        out.push_str(&format!("{pad}{{\n{pad}    unsigned int levy_tag{id} = (unsigned int){read}(levy_src);\n{pad}    memcpy(({dst}), levy_src, {}u); levy_src += {}u;\n{pad}    switch (levy_tag{id}) {{\n", tag_size, tag_size));
                        for (vi, v) in variants.iter().enumerate() {
                            out.push_str(&format!("{pad}    case {vi}u:\n"));
                            for f in &v.fields {
                                if f.ty == IrType::Unit || f.ty == IrType::Never { continue; }
                                let d = format!("(({dst}) + {})", f.offset);
                                self.flat_emit_unpack(f.ty, &d, out, vc, ind + 2);
                            }
                            out.push_str(&format!("{pad}        break;\n"));
                        }
                        out.push_str(&format!("{pad}    default: break;\n{pad}    }}\n{pad}}}\n"));
                    }
                    _ => {
                        let ct = self.c_type(ty);
                        out.push_str(&format!("{pad}memcpy(({dst}), levy_src, sizeof({ct})); levy_src += sizeof({ct});\n"));
                    }
                }
            }
            _ => {
                let ct = self.c_type(ty);
                out.push_str(&format!("{pad}memcpy(({dst}), levy_src, sizeof({ct})); levy_src += sizeof({ct});\n"));
            }
        }
    }

    fn emit_prototype(&mut self, f: &IrFunction) {
        let ret = self.c_type(f.ret);
        let params = self.param_list(f);
        self.out.push_str(&format!("{} {}({});\n", ret, f.c_name, params));
    }

    fn param_list(&self, f: &IrFunction) -> String {
        let mut out = vec!["levy_ctx *ctx".to_string()];
        for p in &f.params {
            out.push(format!("{} {}", self.c_type(p.ty), self.local_c_name(p.local)));
        }
        if f.ret_stack_param {
            out.push("size_t levy_ret_stack".to_string());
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
            IrType::Ref(_) => "NULL".to_string(),
            IrType::Queue(_) | IrType::Sender(_) | IrType::Receiver(_) => "NULL".to_string(),
            IrType::Thread => "0".to_string(),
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
            ("ref", "void *"),
            ("slice", "levy_slice"),
            ("queue", "levy_queue *"),
            ("sender", "levy_queue *"),
            ("receiver", "levy_queue *"),
            ("thread", "int64_t"),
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
                    | IrAggKind::Slice { elem, .. }
                    | IrAggKind::DynArray { elem, .. } => {
                        deps(*elem, &mut ds);
                    }
                    IrAggKind::Optional { inner, .. } => deps(*inner, &mut ds),
                    IrAggKind::ErrorUnion { ok, err, .. } => {
                        deps(*ok, &mut ds);
                        deps(*err, &mut ds);
                    }
                    IrAggKind::Handle | IrAggKind::Pool { .. } => {}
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
                    "{indent}levy_b_append_lit(b, \"()\");\n"
                ));
            }
            IrType::Bool => {
                out.push_str(&format!(
                    "{indent}levy_b_append_bool(b, levy_read_bool({ptr}));\n"
                ));
            }
            IrType::F32 => {
                out.push_str(&format!(
                    "{indent}levy_b_append_f32(b, levy_read_f32({ptr}));\n"
                ));
            }
            IrType::F64 => {
                out.push_str(&format!(
                    "{indent}levy_b_append_f64(b, levy_read_f64({ptr}));\n"
                ));
            }
            IrType::SliceU8 => {
                out.push_str(&format!(
                    "{indent}levy_b_append_slice(b, levy_read_slice({ptr}));\n"
                ));
            }
            IrType::CPtr => {
                out.push_str(&format!(
                    "{indent}levy_b_append_lit(b, \"<ptr>\");\n"
                ));
            }
            IrType::Queue(_) | IrType::Sender(_) | IrType::Receiver(_) => {
                out.push_str(&format!(
                    "{indent}levy_b_append_lit(b, \"<queue>\");\n"
                ));
            }
            IrType::Thread => {
                out.push_str(&format!(
                    "{indent}levy_b_append_i64(b, levy_read_thread({ptr}));\n"
                ));
            }
            t if t.is_signed() || t.is_unsigned() => {
                let suf = type_suffix(t);
                if t.is_signed() {
                    out.push_str(&format!(
                        "{indent}levy_b_append_i64(b, (int64_t)levy_read_{suf}({ptr}));\n"
                    ));
                } else {
                    out.push_str(&format!(
                        "{indent}levy_b_append_u64(b, (uint64_t)levy_read_{suf}({ptr}));\n"
                    ));
                }
            }
            IrType::Agg(j) => {
                let cname = self.c_type(ty);
                let tmp = format!("levy_fv_{}_{}", j, off);
                out.push_str(&format!(
                    "{indent}{cname} {tmp};\n{indent}memcpy(&{tmp}, {ptr}, sizeof {tmp});\n{indent}levy_fmt_agg_{j}(b, &{tmp});\n"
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
                        let fname = format!("f_{}_{}", i, levy_ir::sanitize(&f.name));
                        let decl = self.ffi_struct_field_decl(f.ty, &fname);
                        s.push_str(&format!("    {};\n", decl));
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
                IrAggKind::Array { .. }
                | IrAggKind::Bounded { .. }
                | IrAggKind::Slice { .. }
                | IrAggKind::DynArray { .. }
                | IrAggKind::Optional { .. }
                | IrAggKind::ErrorUnion { .. }
                | IrAggKind::Handle
                | IrAggKind::Pool { .. } => {}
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
                IrAggKind::DynArray { elem, elem_size, .. } => {
                    s.push_str("    int64_t la = levy_read_i64((const unsigned char *)&a + 8);\n    int64_t lb = levy_read_i64((const unsigned char *)&b + 8);\n    if (la != lb) return false;\n");
                    if !matches!(elem, IrType::Unit | IrType::Never) {
                        s.push_str("    if (la <= 0) return true;\n    const unsigned char *da = (const unsigned char *)levy_read_cptr((const unsigned char *)&a + 0);\n    const unsigned char *db = (const unsigned char *)levy_read_cptr((const unsigned char *)&b + 0);\n    for (int64_t levy_i = 0; levy_i < la; levy_i++) {\n");
                        let pa = format!("da + (size_t)levy_i * (size_t){}u", elem_size);
                        let pb = format!("db + (size_t)levy_i * (size_t){}u", elem_size);
                        self.emit_eq_ptr(&mut s, *elem, &pa, &pb, "dyn", "        ");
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
                IrAggKind::Optional { inner, payload_offset, niche, .. } => {
                    if *niche {
                        let off = *payload_offset + 12;
                        s.push_str(&format!("    bool na = levy_read_u32((const unsigned char *)&a + {off}) == 0;\n    bool nb = levy_read_u32((const unsigned char *)&b + {off}) == 0;\n    if (na != nb) return false;\n    if (na) return true;\n"));
                    } else {
                        s.push_str("    uint8_t ta = levy_read_u8((const unsigned char *)&a);\n    uint8_t tb = levy_read_u8((const unsigned char *)&b);\n    if (ta != tb) return false;\n    if (ta == 0) return true;\n");
                    }
                    if !matches!(inner, IrType::Unit | IrType::Never) {
                        let pa = format!("(const unsigned char *)&a + {}", payload_offset);
                        let pb = format!("(const unsigned char *)&b + {}", payload_offset);
                        self.emit_eq_ptr(&mut s, *inner, &pa, &pb, "opt", "    ");
                    }
                    s.push_str("    return true;\n}\n");
                }
                IrAggKind::Handle | IrAggKind::Pool { .. } => {
                    s.push_str("    return memcmp(&a, &b, sizeof a) == 0;\n}\n");
                }
                IrAggKind::ErrorUnion { ok, err, payload_offset, .. } => {
                    s.push_str("    uint8_t ta = levy_read_u8((const unsigned char *)&a);\n    uint8_t tb = levy_read_u8((const unsigned char *)&b);\n    if (ta != tb) return false;\n");
                    s.push_str("    if (ta == 1) {\n");
                    if !matches!(ok, IrType::Unit | IrType::Never) {
                        let pa = format!("(const unsigned char *)&a + {}", payload_offset);
                        let pb = format!("(const unsigned char *)&b + {}", payload_offset);
                        self.emit_eq_ptr(&mut s, *ok, &pa, &pb, "ok", "        ");
                    }
                    s.push_str("        return true;\n    }\n    {\n");
                    if !matches!(err, IrType::Unit | IrType::Never) {
                        let pa = format!("(const unsigned char *)&a + {}", payload_offset);
                        let pb = format!("(const unsigned char *)&b + {}", payload_offset);
                        self.emit_eq_ptr(&mut s, *err, &pa, &pb, "err", "        ");
                    }
                    s.push_str("        return true;\n    }\n}\n");
                }
            }
        }
        s.push('\n');
        // Formatting helper prototypes and definitions.
        for (i, agg) in self.prog.aggregates.iter().enumerate() {
            s.push_str(&format!(
                "static inline void levy_fmt_agg_{}(levy_builder *b, const {} *v);\n",
                i, agg.c_name
            ));
        }
        for (i, agg) in self.prog.aggregates.iter().enumerate() {
            s.push_str(&format!(
                "static inline void levy_fmt_agg_{}(levy_builder *b, const {} *v) {{\n    (void)v; (void)b;\n",
                i, agg.c_name
            ));
            match &agg.kind {
                IrAggKind::Struct { name, fields, .. } => {
                    if fields.is_empty() {
                        s.push_str(&format!(
                            "    levy_b_append_lit(b, \"{}\");\n",
                            escape_c_string(name)
                        ));
                    } else {
                        s.push_str(&format!(
                            "    levy_b_append_lit(b, \"{} \");\n",
                            escape_c_string(name)
                        ));
                        s.push_str("    levy_b_append_lit(b, \"{ \");\n");
                        for (fi, f) in fields.iter().enumerate() {
                            if fi > 0 {
                                s.push_str("    levy_b_append_lit(b, \", \");\n");
                            }
                            s.push_str(&format!(
                                "    levy_b_append_lit(b, \"{}: \");\n",
                                escape_c_string(&f.name)
                            ));
                            self.fmt_value_stmts(f.ty, "v", f.offset, &mut s, "    ");
                        }
                        s.push_str("    levy_b_append_lit(b, \" }\");\n");
                    }
                    s.push_str("    return;\n}\n");
                }
                IrAggKind::Tuple { fields } => {
                    s.push_str("    levy_b_append_lit(b, \"(\");\n");
                    for (fi, f) in fields.iter().enumerate() {
                        if fi > 0 {
                            s.push_str("    levy_b_append_lit(b, \", \");\n");
                        }
                        self.fmt_value_stmts(f.ty, "v", f.offset, &mut s, "    ");
                    }
                    if fields.len() == 1 {
                        s.push_str("    levy_b_append_lit(b, \",\");\n");
                    }
                    s.push_str("    levy_b_append_lit(b, \")\");\n");
                    s.push_str("    return;\n}\n");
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
                                    "            levy_b_append_lit(b, \"{}\");\n",
                                    escape_c_string(&v.name)
                                ));
                            }
                            fields => {
                                // Distinguish tuple vs struct variant by field names: tuple fields are "0","1",...
                                let tuple_like = fields.iter().enumerate().all(|(k, f)| f.name == k.to_string());
                                if tuple_like {
                                    s.push_str(&format!(
                                        "            levy_b_append_lit(b, \"{}(\");\n",
                                        escape_c_string(&v.name)
                                    ));
                                    for (fi, f) in fields.iter().enumerate() {
                                        if fi > 0 {
                                            s.push_str("            levy_b_append_lit(b, \", \");\n");
                                        }
                                        self.fmt_value_stmts(f.ty, "v", f.offset, &mut s, "            ");
                                    }
                                    s.push_str("            levy_b_append_lit(b, \")\");\n");
                                } else {
                                    s.push_str(&format!(
                                        "            levy_b_append_lit(b, \"{} {{ \");\n",
                                        escape_c_string(&v.name)
                                    ));
                                    for (fi, f) in fields.iter().enumerate() {
                                        if fi > 0 {
                                            s.push_str("            levy_b_append_lit(b, \", \");\n");
                                        }
                                        s.push_str(&format!(
                                            "            levy_b_append_lit(b, \"{}: \");\n",
                                            escape_c_string(&f.name)
                                        ));
                                        self.fmt_value_stmts(f.ty, "v", f.offset, &mut s, "            ");
                                    }
                                    s.push_str("            levy_b_append_lit(b, \" }\");\n");
                                }
                            }
                        }
                        s.push_str("            return;\n        }\n");
                    }
                    s.push_str("        default: levy_b_append_lit(b, \"<invalid>\");\n    }\n}\n");
                }
                IrAggKind::Array { elem, elem_size, len } => {
                    if *len == 0 {
                        s.push_str("    levy_b_append_lit(b, \"[]\");\n    return;\n}\n");
                    } else {
                        self.emit_fmt_array_like(&mut s, elem, *elem_size, &format!("(size_t){}u", len), "(const unsigned char *)v", 0);
                    }
                }
                IrAggKind::Bounded { elem, elem_size, len_size, .. } => {
                    s.push_str(&format!("    uint64_t levy_len = {};\n", self.read_len_expr(*len_size, "(const unsigned char *)v")));
                    if *elem == IrType::U8 {
                        s.push_str(&format!(
                            "    levy_slice levy_bytes;\n    levy_bytes.data = (void *)((const unsigned char *)v + {});\n    levy_bytes.len = (int64_t)levy_len;\n    levy_b_append_slice(b, levy_bytes);\n    return;\n}}\n",
                            len_size
                        ));
                    } else {
                        self.emit_fmt_array_like(&mut s, elem, *elem_size, "levy_len", "(const unsigned char *)v", *len_size);
                    }
                }
                IrAggKind::DynArray { elem, elem_size, .. } => {
                    s.push_str("    int64_t levy_len = levy_read_i64((const unsigned char *)v + 8);\n");
                    s.push_str("    const unsigned char *levy_data = (const unsigned char *)levy_read_cptr((const unsigned char *)v + 0);\n");
                    if *elem == IrType::U8 {
                        s.push_str("    if (levy_len > 0 && levy_data != NULL) levy_b_append_bytes(b, levy_data, (size_t)levy_len);\n    return;\n}\n");
                    } else {
                        s.push_str("    levy_b_append_lit(b, \"[\");\n");
                        if matches!(elem, IrType::Unit | IrType::Never) {
                            s.push_str("    for (int64_t levy_i = 0; levy_i < levy_len; levy_i++) {\n        if (levy_i > 0) levy_b_append_lit(b, \", \");\n        levy_b_append_lit(b, \"()\");\n    }\n");
                        } else {
                            let cty = self.c_type(*elem);
                            s.push_str("    for (int64_t levy_i = 0; levy_i < levy_len; levy_i++) {\n        if (levy_i > 0) levy_b_append_lit(b, \", \");\n");
                            s.push_str(&format!("        {cty} levy_el;\n        memcpy(&levy_el, levy_data + (size_t)levy_i * (size_t){}u, sizeof levy_el);\n", elem_size));
                            self.fmt_value_stmts(*elem, "&levy_el", 0, &mut s, "        ");
                            s.push_str("    }\n");
                        }
                        s.push_str("    levy_b_append_lit(b, \"]\");\n    return;\n}\n");
                    }
                }
                IrAggKind::Slice { elem, elem_size, .. } => {
                    s.push_str("    int64_t levy_len = levy_read_i64((const unsigned char *)v + 8);\n");
                    s.push_str("    const unsigned char *levy_data = (const unsigned char *)levy_read_cptr((const unsigned char *)v + 0);\n");
                    let _ = elem_size;
                    s.push_str("    levy_b_append_lit(b, \"[\");\n");
                    if matches!(elem, IrType::Unit | IrType::Never) {
                        s.push_str("    for (int64_t levy_i = 0; levy_i < levy_len; levy_i++) {\n        if (levy_i > 0) levy_b_append_lit(b, \", \");\n        levy_b_append_lit(b, \"()\");\n    }\n");
                    } else {
                        let cty = self.c_type(*elem);
                        s.push_str("    for (int64_t levy_i = 0; levy_i < levy_len; levy_i++) {\n        if (levy_i > 0) levy_b_append_lit(b, \", \");\n");
                        s.push_str(&format!("        {cty} levy_el;\n        memcpy(&levy_el, levy_data + (size_t)levy_i * (size_t){}u, sizeof levy_el);\n", elem_size));
                        self.fmt_value_stmts(*elem, "&levy_el", 0, &mut s, "        ");
                        s.push_str("    }\n");
                    }
                    s.push_str("    levy_b_append_lit(b, \"]\");\n    return;\n}\n");
                }
                IrAggKind::Optional { inner, payload_offset, niche, .. } => {
                    if *niche {
                        let off = *payload_offset + 12;
                        s.push_str(&format!("    if (levy_read_u32((const unsigned char *)v + {off}) == 0) {{ levy_b_append_lit(b, \"null\"); return; }}\n"));
                    } else {
                        s.push_str("    uint8_t levy_tag = levy_read_u8((const unsigned char *)v);\n    if (levy_tag == 0) { levy_b_append_lit(b, \"null\"); return; }\n");
                    }
                    s.push_str("    levy_b_append_lit(b, \"Some(\");\n");
                    self.fmt_value_stmts(*inner, "v", *payload_offset, &mut s, "    ");
                    s.push_str("    levy_b_append_lit(b, \")\");\n    return;\n}\n");
                }
                IrAggKind::Handle => {
                    s.push_str("    levy_b_append_lit(b, \"Handle(\");\n");
                    s.push_str("    levy_b_append_u64(b, levy_read_u64((const unsigned char *)v + 0));\n");
                    s.push_str("    levy_b_append_lit(b, \", \");\n");
                    s.push_str("    levy_b_append_u64(b, (uint64_t)levy_read_u32((const unsigned char *)v + 8));\n");
                    s.push_str("    levy_b_append_lit(b, \", \");\n");
                    s.push_str("    levy_b_append_u64(b, (uint64_t)levy_read_u32((const unsigned char *)v + 12));\n");
                    s.push_str("    levy_b_append_lit(b, \")\");\n    return;\n}\n");
                }
                IrAggKind::Pool { .. } => {
                    s.push_str("    levy_b_append_lit(b, \"Pool(len=\");\n");
                    s.push_str("    levy_b_append_i64(b, levy_read_i64((const unsigned char *)v + 8));\n");
                    s.push_str("    levy_b_append_lit(b, \")\");\n    return;\n}\n");
                }
                IrAggKind::ErrorUnion { ok, err, payload_offset, .. } => {
                    s.push_str("    uint8_t levy_tag = levy_read_u8((const unsigned char *)v);\n    if (levy_tag == 1) {\n        levy_b_append_lit(b, \"Ok(\");\n");
                    self.fmt_value_stmts(*ok, "v", *payload_offset, &mut s, "        ");
                    s.push_str("        levy_b_append_lit(b, \")\");\n        return;\n    }\n    levy_b_append_lit(b, \"Err(\");\n");
                    self.fmt_value_stmts(*err, "v", *payload_offset, &mut s, "    ");
                    s.push_str("    levy_b_append_lit(b, \")\");\n    return;\n}\n");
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
        s.push_str("    levy_b_append_lit(b, \"[\");\n");
        if matches!(elem, IrType::Unit | IrType::Never) {
            s.push_str(&format!("    for (size_t levy_i = 0; levy_i < (size_t)({}); levy_i++) {{\n        if (levy_i > 0) levy_b_append_lit(b, \", \");\n        levy_b_append_lit(b, \"()\");\n    }}\n", len_expr));
        } else {
            let cty = self.c_type(elem);
            let ptr_base = if base_off == 0 {
                base.to_string()
            } else {
                format!("({base} + {base_off})")
            };
            s.push_str(&format!("    for (size_t levy_i = 0; levy_i < (size_t)({}); levy_i++) {{\n        if (levy_i > 0) levy_b_append_lit(b, \", \");\n", len_expr));
            s.push_str(&format!("        {cty} levy_el;\n        memcpy(&levy_el, {ptr_base} + levy_i * (size_t){}u, sizeof levy_el);\n", elem_size));
            self.fmt_value_stmts(elem, "&levy_el", 0, s, "        ");
            s.push_str("    }\n");
        }
        s.push_str("    levy_b_append_lit(b, \"]\");\n    return;\n}\n");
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

    fn emit_func_cleanup(&self, lines: &mut Vec<String>, depth: usize) {
        for (sid, var) in &self.cur_func_saves {
            lines.push(Self::line(depth, &format!("levy_stack_restore(ctx, (size_t){}u, {});", sid, var)));
        }
        lines.push(Self::line(depth, "levy_bail_pop(ctx);"));
    }

    fn emit_defer_block(&mut self, body: &IrBlock, depth: usize, lines: &mut Vec<String>) {
        self.defer_scopes.push(Vec::new());
        self.in_cleanup += 1;
        for st in &body.stmts {
            self.emit_stmt(st, depth, lines);
        }
        if let Some(t) = &body.tail {
            let e = self.emit_expr(t, depth);
            lines.extend(e.pre);
            if !e.code.is_empty() {
                lines.push(Self::line(depth, &format!("(void)({});", e.code)));
            }
        }
        self.in_cleanup -= 1;
        let nested = self.defer_scopes.pop().unwrap_or_default();
        for (_, nb) in nested.into_iter().rev() {
            self.emit_defer_block(&nb, depth, lines);
        }
    }

    fn emit_active_defers(&mut self, depth: usize, lines: &mut Vec<String>) {
        let scopes = self.defer_scopes.clone();
        for sc in scopes.iter().rev() {
            for (_, body) in sc.iter().rev() {
                self.emit_defer_block(body, depth, lines);
            }
        }
    }

    fn loop_contracts_active(&self) -> bool {
        self.opts.contract_mode == ContractMode::Full
    }

    // Type-level arithmetic wraps even in debug builds. Ordinary assertions,
    // snapshots and contract clauses retain the runtime overflow policy.
    fn emit_check_expr(&mut self, id: u32, e: &IrExpr, depth: usize) -> Emit {
        let refinement = self.prog.contracts[id as usize].kind == IrContractKind::Refinement;
        let saved = std::mem::replace(&mut self.in_refinement, refinement);
        let out = self.emit_pure_contract_expr(e, depth);
        self.in_refinement = saved;
        out
    }

    fn emit_pure_contract_expr(&mut self, e: &IrExpr, depth: usize) -> Emit {
        self.pure_expr_depth += 1;
        let out = self.emit_expr(e, depth);
        self.pure_expr_depth -= 1;
        out
    }

    fn emit_loop_invariant_checks(
        &mut self,
        invariants: &[levy_ir::IrLoopCheck],
        depth: usize,
        lines: &mut Vec<String>,
    ) {
        if self.opts.contract_mode != ContractMode::Full {
            return;
        }
        for inv in invariants {
            let gate = self.prog.contracts.get(inv.id as usize).map(|c| c.gate);
            if !self.contract_check_active(gate) {
                continue;
            }
            let cv = self.emit_pure_contract_expr(&inv.cond, depth);
            lines.extend(cv.pre);
            lines.push(Self::line(
                depth,
                &format!("LEVY_CHECK({}u, ({}));", inv.id, cv.code),
            ));
        }
    }

    fn emit_decreases_decl(&mut self, dec: &levy_ir::IrDecreases, depth: usize, lines: &mut Vec<String>) -> String {
        let first = self.tmp_name("dec_first");
        let ty = self.local_type(dec.prev_local);
        let name = self.local_c_name(dec.prev_local);
        if ty != IrType::Unit && ty != IrType::Never {
            lines.push(Self::line(
                depth,
                &format!("{} {} = {};", self.c_type(ty), name, self.zero_value(ty)),
            ));
            lines.push(Self::line(depth, &format!("(void){};", name)));
        }
        lines.push(Self::line(depth, &format!("bool {} = true;", first)));
        lines.push(Self::line(depth, &format!("(void){};", first)));
        first
    }

    fn emit_decreases_entry(
        &mut self,
        dec: &levy_ir::IrDecreases,
        first_tmp: &str,
        depth: usize,
        lines: &mut Vec<String>,
    ) {
        if self.opts.contract_mode != ContractMode::Full {
            return;
        }
        let ty = self.local_type(dec.prev_local);
        if ty == IrType::Unit || ty == IrType::Never {
            return;
        }
        let name = self.local_c_name(dec.prev_local);
        let cty = self.c_type(ty);
        lines.push(Self::line(depth, &format!("if ({}) {{", first_tmp)));
        let mv = self.emit_pure_contract_expr(&dec.measure, depth + 1);
        lines.extend(mv.pre);
        let val = self.convert_code(ty, dec.measure.ty, &mv.code);
        lines.push(Self::line(depth + 1, &format!("{} = {};", name, val)));
        let cond = if ty.is_unsigned() {
            "true".to_string()
        } else {
            format!("({} >= ({})0)", name, cty)
        };
        lines.push(Self::line(
            depth + 1,
            &format!("LEVY_CHECK({}u, ({}));", dec.id_ge, cond),
        ));
        lines.push(Self::line(depth + 1, &format!("{} = false;", first_tmp)));
        lines.push(Self::line(depth, "}"));
    }

    fn emit_decreases_next(
        &mut self,
        dec: &levy_ir::IrDecreases,
        depth: usize,
        lines: &mut Vec<String>,
    ) {
        if self.opts.contract_mode != ContractMode::Full {
            return;
        }
        let ty = self.local_type(dec.prev_local);
        if ty == IrType::Unit || ty == IrType::Never {
            return;
        }
        let prev = self.local_c_name(dec.prev_local);
        let cty = self.c_type(ty);
        let mv = self.emit_pure_contract_expr(&dec.measure, depth);
        lines.extend(mv.pre);
        let val = self.convert_code(ty, dec.measure.ty, &mv.code);
        let next = self.tmp_name("dec_next");
        lines.push(Self::line(depth, &format!("{} {} = {};", cty, next, val)));
        lines.push(Self::line(depth, &format!("(void){};", next)));
        let cond = if ty.is_unsigned() {
            format!("({} < {})", next, prev)
        } else {
            format!("(({} >= ({})0) && ({} < {}))", next, cty, next, prev)
        };
        lines.push(Self::line(
            depth,
            &format!("LEVY_CHECK({}u, ({}));", dec.id_lt, cond),
        ));
        lines.push(Self::line(depth, &format!("{} = {};", prev, next)));
    }

    fn emit_cleanup_and_return(
        &mut self,
        depth: usize,
        lines: &mut Vec<String>,
        ret_code: Option<String>,
        propagating: bool,
    ) {
        // Postconditions run at the exit label while result/params are live,
        // before any defer block or stack restore (LEVY_SPEC §12.6.3). Mask an
        // in-flight bail target while contract checks and defers run so pure
        // call sites cannot mistake the outer unwind for their own failure.
        let saved_target = self.tmp_name("saved_err_target");
        lines.push(Self::line(depth, &format!("int {} = ctx->err_target;", saved_target)));
        lines.push(Self::line(depth, "ctx->err_target = LEVY_ERR_NONE;"));
        self.emit_exit_contract_checks(depth, lines, ret_code.as_deref(), propagating);
        self.emit_active_defers(depth, lines);
        lines.push(Self::line(depth, &format!("ctx->err_target = {};", saved_target)));
        self.emit_all_endpoint_releases(depth, lines);
        self.emit_func_cleanup(lines, depth);
        match ret_code {
            Some(c) => lines.push(Self::line(depth, &format!("return {};", c))),
            None => lines.push(Self::line(depth, "return;")),
        }
    }

    fn cur_agg_kind(&self, t: IrType) -> Option<IrAggKind> {
        match t {
            IrType::Agg(i) => self.prog.aggregates.get(i as usize).map(|a| a.kind.clone()),
            _ => None,
        }
    }

    fn emit_post_checks(&mut self, list: &[levy_ir::IrPostCheck], depth: usize, lines: &mut Vec<String>) {
        for pc in list {
            let gate = self.prog.contracts.get(pc.id as usize).map(|c| c.gate);
            if !self.contract_check_active(gate) {
                continue;
            }
            lines.push(Self::line(depth, "{"));
            let cv = self.emit_check_expr(pc.id, &pc.cond, depth + 1);
            lines.extend(cv.pre);
            lines.push(Self::line(
                depth + 1,
                &format!("LEVY_CHECK({}u, ({}));", pc.id, cv.code),
            ));
            lines.push(Self::line(depth, "}"));
        }
    }

    fn emit_exit_contract_checks(
        &mut self,
        depth: usize,
        lines: &mut Vec<String>,
        ret_code: Option<&str>,
        propagating: bool,
    ) {
        if self.opts.contract_mode != ContractMode::Full {
            return;
        }
        let contracts = self.cur_contracts.clone();
        let has_any = !contracts.ensures.is_empty()
            || !contracts.ensures_err.is_empty()
            || !contracts.return_refinements.is_empty();
        if !has_any {
            return;
        }
        let ret_ty = self.cur_ret;
        let unit_ret = ret_ty == IrType::Unit || ret_ty == IrType::Never;
        let rv_name = if !unit_ret {
            if let Some(code) = ret_code {
                let tmp = self.tmp_name("exitv");
                lines.push(Self::line(
                    depth,
                    &format!("{} {} = {};", self.c_type(ret_ty), tmp, code),
                ));
                lines.push(Self::line(depth, &format!("(void){};", tmp)));
                Some(tmp)
            } else {
                None
            }
        } else {
            None
        };
        let result_local = contracts.result_local;
        let err_local = contracts.err_local;
        match self.cur_agg_kind(ret_ty) {
            Some(IrAggKind::ErrorUnion { ok_size, err, err_size, payload_offset, .. }) => {
                let rv = rv_name.as_deref().unwrap_or("levy_dummy");
                lines.push(Self::line(
                    depth,
                    &format!(
                        "if (levy_read_u8((const unsigned char *)&{rv}) == 1) {{"
                    ),
                ));
                let _ = ok_size;
                if let Some(rl) = result_local {
                    let lty = self.local_type(rl);
                    if lty != IrType::Unit && lty != IrType::Never {
                        let rname = self.local_c_name(rl);
                        lines.push(Self::line(
                            depth + 1,
                            &format!(
                                "memcpy(&{}, (const unsigned char *)&{rv} + {}, sizeof {});",
                                rname, payload_offset, rname
                            ),
                        ));
                    }
                }
                if !propagating {
                    self.emit_post_checks(&contracts.ensures, depth + 1, lines);
                    self.emit_post_checks(&contracts.return_refinements, depth + 1, lines);
                }
                lines.push(Self::line(depth, "} else {"));
                if let Some(el) = err_local {
                    let lty = self.local_type(el);
                    if lty != IrType::Unit && lty != IrType::Never {
                        let ename = self.local_c_name(el);
                        lines.push(Self::line(
                            depth + 1,
                            &format!(
                                "memcpy(&{}, (const unsigned char *)&{rv} + {}, (size_t){}u);",
                                ename, payload_offset, err_size
                            ),
                        ));
                    }
                }
                // Match ensures_err clauses against the error value.
                let tag_info = match err {
                    IrType::Agg(ei) => match self.prog.aggregates.get(ei as usize).map(|a| &a.kind) {
                        Some(IrAggKind::Enum { tag_size, .. }) => Some(*tag_size),
                        _ => None,
                    },
                    _ => None,
                };
                let err_ptr = if let Some(el) = err_local {
                    let lname = self.local_c_name(el);
                    format!("(const unsigned char *)&{lname}")
                } else {
                    format!("((const unsigned char *)&{rv} + {payload_offset})")
                };
                for pc in &contracts.ensures_err {
                    let gate = self.prog.contracts.get(pc.id as usize).map(|c| c.gate);
                    if !self.contract_check_active(gate) {
                        continue;
                    }
                    let emit_pc = |this: &mut Self, lns: &mut Vec<String>, d: usize| {
                        lns.push(Self::line(d, "{"));
                        let cv = this.emit_pure_contract_expr(&pc.cond, d + 1);
                        lns.extend(cv.pre);
                        lns.push(Self::line(
                            d + 1,
                            &format!("LEVY_CHECK({}u, ({}));", pc.id, cv.code),
                        ));
                        lns.push(Self::line(d, "}"));
                    };
                    if let Some(v) = pc.target_variant {
                        let tag_ok = match tag_info {
                            Some(1) => format!("levy_read_u8({err_ptr}) == {}u", v),
                            Some(_) => format!("levy_read_u16({err_ptr}) == {}u", v),
                            None => "true".to_string(),
                        };
                        lines.push(Self::line(depth + 1, &format!("if ({}) {{", tag_ok)));
                        emit_pc(self, lines, depth + 2);
                        lines.push(Self::line(depth + 1, "}"));
                    } else {
                        emit_pc(self, lines, depth + 1);
                    }
                }
                lines.push(Self::line(depth, "}"));
            }
            Some(IrAggKind::Optional { payload_offset, .. }) => {
                let rv = rv_name.as_deref().unwrap_or("levy_dummy");
                lines.push(Self::line(
                    depth,
                    &format!("if (levy_read_u8((const unsigned char *)&{rv}) == 1) {{"),
                ));
                if let Some(rl) = result_local {
                    let lty = self.local_type(rl);
                    if lty != IrType::Unit && lty != IrType::Never {
                        let rname = self.local_c_name(rl);
                        lines.push(Self::line(
                            depth + 1,
                            &format!(
                                "memcpy(&{}, (const unsigned char *)&{rv} + {}, sizeof {});",
                                rname, payload_offset, rname
                            ),
                        ));
                    }
                }
                if !propagating {
                    self.emit_post_checks(&contracts.ensures, depth + 1, lines);
                    self.emit_post_checks(&contracts.return_refinements, depth + 1, lines);
                }
                lines.push(Self::line(depth, "} else {"));
                // Null exit: evaluate matching ensures_err clauses (no payload).
                if !contracts.ensures_err.is_empty() {
                    let filtered: Vec<levy_ir::IrPostCheck> = contracts
                        .ensures_err
                        .iter()
                        .filter(|pc| pc.target_variant.is_none())
                        .cloned()
                        .collect();
                    self.emit_post_checks(&filtered, depth + 1, lines);
                }
                lines.push(Self::line(depth, "}"));
            }
            _ => {
                if !propagating {
                    if let Some(rl) = result_local {
                        let lty = self.local_type(rl);
                        if lty != IrType::Unit && lty != IrType::Never {
                            let rname = self.local_c_name(rl);
                            if let Some(rv) = rv_name.as_deref() {
                                lines.push(Self::line(
                                    depth,
                                    &format!("{} = {};", rname, rv),
                                ));
                            }
                        }
                    }
                    self.emit_post_checks(&contracts.ensures, depth, lines);
                    self.emit_post_checks(&contracts.return_refinements, depth, lines);
                } else {
                    let mut err_ptr: Option<(String, u64)> = None;
                    if let Some(el) = err_local {
                        let lty = self.local_type(el);
                        if lty != IrType::Unit && lty != IrType::Never {
                            let ename = self.local_c_name(el);
                            lines.push(Self::line(
                                depth,
                                &format!(
                                    "if (ctx->err_slot != NULL) memcpy(&{}, ctx->err_slot, sizeof {});",
                                    ename, ename
                                ),
                            ));
                            if let Some(IrAggKind::Enum { tag_size, .. }) = self.cur_agg_kind(lty) {
                                err_ptr = Some((ename, tag_size));
                            }
                        }
                    }
                    for pc in &contracts.ensures_err {
                        let gate = self.prog.contracts.get(pc.id as usize).map(|c| c.gate);
                        if !self.contract_check_active(gate) {
                            continue;
                        }
                        let emit_pc = |this: &mut Self, lns: &mut Vec<String>, d: usize| {
                            lns.push(Self::line(d, "{"));
                            let cv = this.emit_pure_contract_expr(&pc.cond, d + 1);
                            lns.extend(cv.pre);
                            lns.push(Self::line(
                                d + 1,
                                &format!("LEVY_CHECK({}u, ({}));", pc.id, cv.code),
                            ));
                            lns.push(Self::line(d, "}"));
                        };
                        if let Some(v) = pc.target_variant {
                            let tag_ok = match &err_ptr {
                                Some((ename, 1)) => format!(
                                    "levy_read_u8((const unsigned char *)&{ename}) == {v}u"
                                ),
                                Some((ename, _)) => format!(
                                    "levy_read_u16((const unsigned char *)&{ename}) == {v}u"
                                ),
                                None => "false".to_string(),
                            };
                            lines.push(Self::line(depth, &format!("if ({}) {{", tag_ok)));
                            emit_pc(self, lines, depth + 1);
                            lines.push(Self::line(depth, "}"));
                        } else {
                            emit_pc(self, lines, depth);
                        }
                    }
                }
            }
        }
    }

    fn emit_bail_check(&mut self, depth: usize, lines: &mut Vec<String>) {
        if self.in_cleanup > 0 || self.pure_expr_depth > 0 {
            return;
        }
        let tid = self.cur_target_id;
        let ret = self.cur_ret;
        let unit = ret == IrType::Unit || ret == IrType::Never;
        lines.push(Self::line(depth, "if (ctx->err_target != LEVY_ERR_NONE) {"));
        lines.push(Self::line(depth + 1, &format!("if (ctx->err_target == {}) {{", tid)));
        lines.push(Self::line(depth + 2, "ctx->err_target = LEVY_ERR_NONE;"));
        if !unit {
            let cty = self.c_type(ret);
            let tmp = self.tmp_name("caught");
            lines.push(Self::line(depth + 2, &format!("{} {};", cty, tmp)));
            lines.push(Self::line(
                depth + 2,
                &format!("memcpy(&{}, levy_bail_store, sizeof {});", tmp, tmp),
            ));
            self.emit_cleanup_and_return(depth + 2, lines, Some(tmp), false);
        } else {
            self.emit_cleanup_and_return(depth + 2, lines, None, false);
        }
        lines.push(Self::line(depth + 1, "} else {"));
        if !unit {
            let cty = self.c_type(ret);
            let tmp = self.tmp_name("propzero");
            if let Some(IrAggKind::ErrorUnion { err_size, payload_offset, .. }) =
                self.cur_agg_kind(ret)
            {
                lines.push(Self::line(depth + 2, &format!("{} {} = {{0}};", cty, tmp)));
                if let Some(tid_target) = Some(self.cur_target_id) {
                    let _ = tid_target;
                }
                lines.push(Self::line(
                    depth + 2,
                    &format!(
                        "if (ctx->err_slot != NULL) memcpy((unsigned char *)&{} + {}, (const unsigned char *)ctx->err_slot + {}, (size_t){}u);",
                        tmp, payload_offset, payload_offset, err_size
                    ),
                ));
            } else {
                let z = self.zero_value(ret);
                lines.push(Self::line(depth + 2, &format!("{} {} = {};", cty, tmp, z)));
            }
            self.emit_cleanup_and_return(depth + 2, lines, Some(tmp), true);
        } else {
            self.emit_cleanup_and_return(depth + 2, lines, None, true);
        }
        lines.push(Self::line(depth + 1, "}"));
        lines.push(Self::line(depth, "}"));
    }

    fn emit_function(&mut self, f: &IrFunction) {
        self.tmp = 0;
        self.cur_ret = f.ret;
        self.cur_target_id = f.def_id as i32 + 1;
        self.cur_contracts = f.contracts.clone();
        self.in_cleanup = 0;
        self.cur_fn_is_thread = f.is_thread;
        let ret = self.c_type(f.ret);
        let params = self.param_list(f);
        self.emit_line_directive(f.signature_span, 0);
        self.out.push_str(&format!("{} {}({}) {{\n", ret, f.c_name, params));
        let mut prologue = String::from("    (void)ctx;");
        if f.ret_stack_param {
            prologue.push_str(" size_t levy_dst_stack = levy_ret_stack; (void)levy_dst_stack;");
        }
        self.cur_func_saves.clear();
        let sid_count = f.stack_count.max(1);
        for sid in f.stack_base..f.stack_base + sid_count {
            let var = self.tmp_name("fstk");
            self.cur_func_saves.push((sid, var.clone()));
            prologue.push_str(&format!(
                " unsigned char *{} = levy_stack_top(ctx, (size_t){}u); (void){};",
                var, sid, var
            ));
        }
        let unit_ret = f.ret == IrType::Unit || f.ret == IrType::Never;
        if unit_ret {
            prologue.push_str(&format!(
                " levy_bail_frame levy_frame; (void)levy_frame; unsigned char levy_bail_store[1]; (void)levy_bail_store; levy_bail_push(ctx, &levy_frame, {}, levy_bail_store, 0);",
                self.cur_target_id
            ));
        } else {
            let cty = self.c_type(f.ret);
            prologue.push_str(&format!(
                " levy_bail_frame levy_frame; (void)levy_frame; unsigned char levy_bail_store[sizeof({})]; (void)levy_bail_store; levy_bail_push(ctx, &levy_frame, {}, levy_bail_store, sizeof({}));",
                cty, self.cur_target_id, cty
            ));
        }
        prologue.push('\n');
        self.out.push_str(&prologue);
        for p in &f.params {
            self.out.push_str(&format!("    (void){};\n", self.local_c_name(p.local)));
        }
        let mut lines = Vec::new();
        self.defer_scopes.clear();
        self.defer_scopes.push(Vec::new());
        self.endpoint_scopes.clear();
        self.endpoint_scopes.push(Vec::new());
        self.loop_defer_depths.clear();
        self.loop_endpoint_depths.clear();
        for p in &f.params {
            if self.local_drops_endpoint(p.local) {
                if let Some(kind) = self.local_endpoint_kind(p.local) {
                    if let Some(scope) = self.endpoint_scopes.last_mut() {
                        scope.push((p.local, kind));
                    }
                }
            }
        }
        if let Some(body) = &f.body {
            for st in &body.stmts {
                self.emit_stmt(st, 1, &mut lines);
            }
            if let Some(tail) = &body.tail {
                let t = self.emit_expr(tail, 1);
                lines.extend(t.pre);
                if unit_ret {
                    if !t.code.is_empty() {
                        lines.push(Self::line(1, &format!("(void)({});", t.code)));
                    }
                    self.emit_cleanup_and_return(1, &mut lines, None, false);
                } else {
                    let val = self.convert_code(f.ret, t.ty, &t.code);
                    let rtmp = self.tmp_name("retv");
                    lines.push(Self::line(1, &format!("{} {} = {};", ret, rtmp, val)));
                    self.emit_cleanup_and_return(1, &mut lines, Some(rtmp), false);
                }
            } else if unit_ret {
                self.emit_cleanup_and_return(1, &mut lines, None, false);
            } else {
                let z = self.zero_value(f.ret);
                let rtmp = self.tmp_name("retv");
                lines.push(Self::line(1, &format!("{} {} = {};", ret, rtmp, z)));
                self.emit_cleanup_and_return(1, &mut lines, Some(rtmp), false);
            }
        } else if unit_ret {
            self.emit_cleanup_and_return(1, &mut lines, None, false);
        } else {
            let z = self.zero_value(f.ret);
            let rtmp = self.tmp_name("retv");
            lines.push(Self::line(1, &format!("{} {} = {};", ret, rtmp, z)));
            self.emit_cleanup_and_return(1, &mut lines, Some(rtmp), false);
        }
        self.defer_scopes.clear();
        self.endpoint_scopes.clear();
        self.loop_defer_depths.clear();
        self.loop_endpoint_depths.clear();
        for l in lines {
            self.out.push_str(&l);
        }
        self.cur_func_saves.clear();
        self.out.push_str("}\n\n");
    }

    fn emit_main_wrapper(&mut self) {
        let nstacks = self.prog.n_stacks.max(1);
        self.out.push_str("void levy_init(int argc, char **argv) {\n");
        self.out.push_str("    (void)argc; (void)argv;\n");
        self.out.push_str("    if (levy_global_ctx_ready) return;\n");
        self.out.push_str(&format!(
            "    if (!levy_ctx_init(&levy_global_ctx, (size_t){}u, 0)) {{\n",
            nstacks
        ));
        self.out.push_str("        fputs(\"levy runtime error: failed to initialize context\\n\", stderr);\n");
        self.out.push_str("        levy_global_ctx_ready = false;\n");
        self.out.push_str("        return;\n");
        self.out.push_str("    }\n");
        self.out.push_str("    levy_globals_init(&levy_global_ctx);\n");
        self.out.push_str("    levy_global_ctx_ready = true;\n");
        self.out.push_str("}\n\n");
        self.out.push_str("void levy_exit(void) {\n");
        self.out.push_str("    if (!levy_global_ctx_ready) return;\n");
        self.out.push_str("    levy_ctx_destroy(&levy_global_ctx);\n");
        self.out.push_str("    levy_global_ctx_ready = false;\n");
        self.out.push_str("}\n\n");
        if let Some(entry) = self.prog.entry() {
            let cname = entry.c_name.clone();
            let ret = entry.ret;
            self.out.push_str("int levy_main(levy_ctx *ctx, int argc, char **argv) {\n");
            self.out.push_str("    (void)argc; (void)argv;\n");
            let extra = if entry.ret_stack_param {
                format!(", (size_t){}u", entry.temp_stack)
            } else {
                String::new()
            };
            if ret == IrType::Unit || ret == IrType::Never {
                self.out.push_str(&format!("    {}(ctx{});\n", cname, extra));
                self.out.push_str("    return 0;\n");
            } else {
                self.out.push_str(&format!(
                    "    return (int)({})({}(ctx{}));\n",
                    self.c_type(ret),
                    cname,
                    extra
                ));
            }
            self.out.push_str("}\n\n");
            self.out.push_str("#ifndef LEVY_NO_MAIN\n");
            self.out.push_str("int main(int argc, char **argv) {\n");
            self.out.push_str("    levy_init(argc, argv);\n");
            self.out.push_str("    if (!levy_global_ctx_ready) return 1;\n");
            self.out.push_str("    int rc = levy_main(&levy_global_ctx, argc, argv);\n");
            self.out.push_str("    levy_exit();\n");
            self.out.push_str("    return rc;\n");
            self.out.push_str("}\n");
            self.out.push_str("#endif\n");
        }
    }

    fn local_endpoint_kind(&self, id: u32) -> Option<i32> {
        match self.local_map.get(&id).map(|l| l.ty) {
            Some(IrType::Sender(_)) => Some(1),
            Some(IrType::Receiver(_)) => Some(2),
            _ => None,
        }
    }

    fn local_drops_endpoint(&self, id: u32) -> bool {
        match self.local_map.get(&id) {
            // Moved source locals are nulled at the Move site; releasing the
            // (possibly null) local at scope exit is therefore safe on every
            // control-flow path. Thread fn endpoint parameters are owned by
            // the runtime handle table until the worker exits.
            Some(l) if !(l.is_param && self.cur_fn_is_thread) => {
                matches!(l.ty, IrType::Sender(_) | IrType::Receiver(_))
            }
            _ => false,
        }
    }

    fn globals_stack_id(&self) -> u32 {
        self.prog.n_stacks.max(1) as u32
    }

    fn thread_dyn_globals(&self, f: &IrFunction) -> Vec<(u32, String, usize)> {
        let mut out = Vec::new();
        for &def_id in &f.used_globals {
            let Some(g) = self.prog.globals.iter().find(|g| g.def_id == def_id) else {
                continue;
            };
            if !g.mutable || g.ty == IrType::Unit || g.ty == IrType::Never {
                continue;
            }
            if !self.type_contains_dyn(g.ty) {
                continue;
            }
            let Some(hid) = self.flat_id(g.ty) else { continue };
            out.push((hid as u32, g.c_field.clone(), 0));
        }
        out
    }

    fn emit_endpoint_releases(&self, entries: &[(u32, i32)], depth: usize, lines: &mut Vec<String>) {
        for &(id, kind) in entries.iter().rev() {
            let name = self.local_c_name(id);
            lines.push(Self::line(
                depth,
                &format!(
                    "if ({} != NULL) {{ levy_q_release_kind({}, {}); {} = NULL; }}",
                    name, name, kind, name
                ),
            ));
        }
    }

    fn emit_all_endpoint_releases(&self, depth: usize, lines: &mut Vec<String>) {
        for scope in self.endpoint_scopes.iter().rev() {
            self.emit_endpoint_releases(scope, depth, lines);
        }
    }

    fn emit_block_enter(&mut self, b: &IrBlock, depth: usize, lines: &mut Vec<String>) -> Vec<(u32, String)> {
        let mut saves: Vec<(u32, String)> = Vec::new();
        let mut seen: Vec<u32> = Vec::new();
        for &sid in &b.scope_stacks {
            if sid == levy_ir::RET_DST_STACK || seen.contains(&sid) {
                continue;
            }
            seen.push(sid);
            let var = self.tmp_name("sblk");
            lines.push(Self::line(depth, &format!("unsigned char *{} = levy_stack_top(ctx, (size_t){}u);", var, sid)));
            lines.push(Self::line(depth, &format!("(void){};", var)));
            saves.push((sid, var));
        }
        self.scope_saves.push(saves.clone());
        self.defer_scopes.push(Vec::new());
        self.endpoint_scopes.push(Vec::new());
        for s in &b.stmts {
            self.emit_stmt(s, depth, lines);
        }
        saves
    }

    fn emit_block_exit(&mut self, saves: Vec<(u32, String)>, depth: usize, lines: &mut Vec<String>) {
        let defers = self.defer_scopes.pop().unwrap_or_default();
        for (_, db) in defers.into_iter().rev() {
            self.emit_defer_block(&db, depth, lines);
        }
        let eps = self.endpoint_scopes.pop().unwrap_or_default();
        self.emit_endpoint_releases(&eps, depth, lines);
        self.scope_saves.pop();
        for (sid, var) in saves {
            lines.push(Self::line(depth, &format!("levy_stack_restore(ctx, (size_t){}u, {});", sid, var)));
        }
    }

    fn emit_block(&mut self, b: &IrBlock, depth: usize, lines: &mut Vec<String>) {
        let saves = self.emit_block_enter(b, depth, lines);
        self.emit_block_exit(saves, depth, lines);
    }

    fn emit_loop_jump_restores(&mut self, depth: usize, lines: &mut Vec<String>) {
        if let Some(&dbound) = self.loop_defer_depths.last() {
            let scopes = self.defer_scopes.clone();
            for sc in scopes.iter().skip(dbound).rev() {
                for (_, body) in sc.iter().rev() {
                    self.emit_defer_block(body, depth, lines);
                }
            }
        }
        if let Some(&eboundary) = self.loop_endpoint_depths.last() {
            let scopes = self.endpoint_scopes.clone();
            for scope in scopes.iter().skip(eboundary).rev() {
                self.emit_endpoint_releases(scope, depth, lines);
            }
        }
        let Some(&boundary) = self.loop_scope_depths.last() else { return };
        for scopes in self.scope_saves[boundary..].iter().rev() {
            for (sid, var) in scopes.iter().rev() {
                lines.push(Self::line(depth, &format!("levy_stack_restore(ctx, (size_t){}u, {});", sid, var)));
            }
        }
    }

    /// Emit a loop body: statements plus any trailing expression evaluated for
    /// effect (e.g. an `if cond { break; }` parsed as a block tail).
    fn emit_loop_body(&mut self, b: &IrBlock, depth: usize, lines: &mut Vec<String>) {
        let boundary = self.scope_saves.len();
        let dboundary = self.defer_scopes.len();
        let eboundary = self.endpoint_scopes.len();
        self.loop_scope_depths.push(boundary);
        self.loop_defer_depths.push(dboundary);
        self.loop_endpoint_depths.push(eboundary);
        let saves = self.emit_block_enter(b, depth, lines);
        if let Some(t) = &b.tail {
            let e = self.emit_expr(t, depth);
            lines.extend(e.pre);
            if !e.code.is_empty() {
                lines.push(Self::line(depth, &format!("(void)({});", e.code)));
            }
        }
        self.emit_block_exit(saves, depth, lines);
        self.loop_endpoint_depths.pop();
        self.loop_defer_depths.pop();
        self.loop_scope_depths.pop();
    }

    fn collect_pat_locals(&self, pat: &IrPattern, out: &mut Vec<u32>) {
        match pat {
            IrPattern::Bind { local, inner } => {
                if !out.contains(local) {
                    out.push(*local);
                }
                if let Some(p) = inner {
                    self.collect_pat_locals(p, out);
                }
            }
            IrPattern::Tuple(ps) | IrPattern::Or(ps) => {
                if matches!(pat, IrPattern::Or(_)) {
                    if let Some(p) = ps.first() {
                        self.collect_pat_locals(p, out);
                    }
                } else {
                    for p in ps {
                        self.collect_pat_locals(p, out);
                    }
                }
            }
            IrPattern::Enum { fields, .. } => {
                for p in fields {
                    self.collect_pat_locals(p, out);
                }
            }
            IrPattern::Some(p) | IrPattern::Ok(p) | IrPattern::Err(p) => {
                self.collect_pat_locals(p, out);
            }
            _ => {}
        }
    }

    fn emit_pattern_assign(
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
                    pre.push(Self::line(
                        depth,
                        &format!("memcpy(&{name}, (const unsigned char *)&{base} + {off}, sizeof {name});"),
                    ));
                }
                if let Some(p) = inner {
                    self.emit_pattern_assign(p, base, ty, off, depth, pre);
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
                        self.emit_pattern_assign(p, base, f.ty, off + f.offset, depth, pre);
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
                        self.emit_pattern_assign(p, base, f.ty, off + f.offset, depth, pre);
                    }
                }
            }
            IrPattern::Some(inner) => {
                let (it, po) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::Optional { inner, payload_offset, .. }) => (*inner, *payload_offset),
                        _ => (IrType::Unit, 8),
                    },
                    _ => (IrType::Unit, 8),
                };
                self.emit_pattern_assign(inner, base, it, off + po, depth, pre);
            }
            IrPattern::Ok(inner) => {
                let (it, po) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::ErrorUnion { ok, payload_offset, .. }) => (*ok, *payload_offset),
                        _ => (IrType::Unit, 8),
                    },
                    _ => (IrType::Unit, 8),
                };
                self.emit_pattern_assign(inner, base, it, off + po, depth, pre);
            }
            IrPattern::Err(inner) => {
                let (et, po) = match ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::ErrorUnion { err, payload_offset, .. }) => (*err, *payload_offset),
                        _ => (IrType::Unit, 8),
                    },
                    _ => (IrType::Unit, 8),
                };
                self.emit_pattern_assign(inner, base, et, off + po, depth, pre);
            }
            IrPattern::Or(ps) => {
                if let Some(p) = ps.first() {
                    self.emit_pattern_assign(p, base, ty, off, depth, pre);
                }
            }
            IrPattern::Null | IrPattern::Wildcard | IrPattern::Bool(_)
            | IrPattern::IntRange { .. } | IrPattern::Str(_) => {}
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
                if self.local_drops_endpoint(*local) {
                    if let Some(kind) = self.local_endpoint_kind(*local) {
                        if let Some(scope) = self.endpoint_scopes.last_mut() {
                            scope.push((*local, kind));
                        }
                    }
                }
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
            IrStmt::AssignPlace { place, op, rhs, saved_value, span } => {
                let _ = span;
                let pty = place.ty();
                if pty != IrType::Unit && pty != IrType::Never {
                    let (ptr, _) = self.emit_place_ptr(place, depth, lines);
                    let saved = saved_value.map(|id| self.local_c_name(id));
                    if *op == AssignOp::Eq {
                        let e = self.emit_expr(rhs, depth);
                        lines.extend(e.pre);
                        let val = self.convert_code(pty, e.ty, &e.code);
                        let tmp = saved.unwrap_or_else(|| self.tmp_name("pv"));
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
                        let e = self.emit_expr(rhs, depth);
                        lines.extend(e.pre);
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
                        let nv = saved.unwrap_or_else(|| self.tmp_name("pnew"));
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
                let ret_ty = self.cur_ret;
                let unit_ret = ret_ty == IrType::Unit || ret_ty == IrType::Never;
                if let Some(expr) = expr {
                    let e = self.emit_expr(expr, depth);
                    lines.extend(e.pre);
                    if unit_ret || e.ty == IrType::Unit || e.ty == IrType::Never {
                        if !e.code.is_empty() && !unit_ret {
                            lines.push(Self::line(depth, &format!("(void)({});", e.code)));
                        } else if !e.code.is_empty() && unit_ret {
                            lines.push(Self::line(depth, &format!("(void)({});", e.code)));
                        }
                        if unit_ret {
                            self.emit_cleanup_and_return(depth, lines, None, false);
                        } else {
                            let z = self.zero_value(ret_ty);
                            let rtmp = self.tmp_name("retv");
                            lines.push(Self::line(depth, &format!("{} {} = {};", self.c_type(ret_ty), rtmp, z)));
                            self.emit_cleanup_and_return(depth, lines, Some(rtmp), false);
                        }
                    } else {
                        let val = self.convert_code(ret_ty, e.ty, &e.code);
                        let rtmp = self.tmp_name("retv");
                        lines.push(Self::line(depth, &format!("{} {} = {};", self.c_type(ret_ty), rtmp, val)));
                        self.emit_cleanup_and_return(depth, lines, Some(rtmp), false);
                    }
                } else if unit_ret {
                    self.emit_cleanup_and_return(depth, lines, None, false);
                } else {
                    let z = self.zero_value(ret_ty);
                    let rtmp = self.tmp_name("retv");
                    lines.push(Self::line(depth, &format!("{} {} = {};", self.c_type(ret_ty), rtmp, z)));
                    self.emit_cleanup_and_return(depth, lines, Some(rtmp), false);
                }
            }
            IrStmt::While { cond, body, contracts, span } => {
                let _ = span;
                let has_contracts = !contracts.invariants.is_empty() || contracts.decreases.is_some();
                if has_contracts && self.loop_contracts_active() {
                    let first_tmp = match &contracts.decreases {
                        Some(dec) => Some(self.emit_decreases_decl(dec, depth, lines)),
                        None => None,
                    };
                    lines.push(Self::line(depth, "for (;;) {"));
                    self.emit_loop_invariant_checks(&contracts.invariants, depth + 1, lines);
                    if let (Some(dec), Some(first)) = (&contracts.decreases, &first_tmp) {
                        self.emit_decreases_entry(dec, first, depth + 1, lines);
                    }
                    let c = self.emit_expr(cond, depth + 1);
                    lines.extend(c.pre);
                    lines.push(Self::line(depth + 1, &format!("if (!({})) break;", c.code)));
                    let cont_label = self.tmp_name("cont");
                    self.continue_labels.push(Some(cont_label.clone()));
                    self.emit_loop_body(body, depth + 1, lines);
                    self.continue_labels.pop();
                    lines.push(Self::line(depth + 1, &format!("if (0) goto {};", cont_label)));
                    lines.push(Self::line(depth + 1, &format!("{}: ;", cont_label)));
                    if let Some(dec) = &contracts.decreases {
                        self.emit_decreases_next(dec, depth + 1, lines);
                    }
                    lines.push(Self::line(depth, "}"));
                } else {
                    let c = self.emit_expr(cond, depth);
                    if c.pre.is_empty() {
                        lines.push(Self::line(depth, &format!("while ({}) {{", c.code)));
                        self.continue_labels.push(None);
                        self.emit_loop_body(body, depth + 1, lines);
                        self.continue_labels.pop();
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
                        self.continue_labels.push(None);
                        self.emit_loop_body(body, depth + 1, lines);
                        self.continue_labels.pop();
                        lines.push(Self::line(depth, "}"));
                    }
                }
            }
            IrStmt::ForRange { local, start, end, inclusive, body, contracts, span } => {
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
                let has_contracts = !contracts.invariants.is_empty() || contracts.decreases.is_some();
                let full_contracts = has_contracts && self.loop_contracts_active();
                let first_tmp = if full_contracts {
                    match &contracts.decreases {
                        Some(dec) => Some(self.emit_decreases_decl(dec, depth, lines)),
                        None => None,
                    }
                } else {
                    None
                };
                lines.push(Self::line(depth, "for (;;) {"));
                if full_contracts {
                    self.emit_loop_invariant_checks(&contracts.invariants, depth + 1, lines);
                    if let (Some(dec), Some(first)) = (&contracts.decreases, &first_tmp) {
                        self.emit_decreases_entry(dec, first, depth + 1, lines);
                    }
                }
                let cmp = if *inclusive { "<=" } else { "<" };
                lines.push(Self::line(
                    depth + 1,
                    &format!("if (!({} {} {})) break;", name, cmp, etmp),
                ));
                let cont_label = self.tmp_name("cont");
                self.continue_labels.push(Some(cont_label.clone()));
                self.emit_loop_body(body, depth + 1, lines);
                lines.push(Self::line(depth + 1, &format!("if (0) goto {};", cont_label)));
                lines.push(Self::line(depth + 1, &format!("{}: ;", cont_label)));
                self.continue_labels.pop();
                if full_contracts {
                    if *inclusive {
                        // Inclusive ranges stop after the iteration whose
                        // index equals the end bound; there is no back-edge,
                        // so neither invariant nor decreases is re-checked.
                        lines.push(Self::line(
                            depth + 1,
                            &format!("if ({} == {}) break;", name, etmp),
                        ));
                    }
                    lines.push(Self::line(
                        depth + 1,
                        &format!("{} = ({})({} + 1);", name, self.c_type(ty), name),
                    ));
                    if let Some(dec) = &contracts.decreases {
                        self.emit_decreases_next(dec, depth + 1, lines);
                    }
                } else {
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
                }
                lines.push(Self::line(depth, "}"));
            }
            IrStmt::ForEach { local, index_local, iter, body, by_ref, contracts, span } => {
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
                    let has_contracts = !contracts.invariants.is_empty() || contracts.decreases.is_some();
                    let full_contracts = has_contracts && self.loop_contracts_active();
                    let itmp = self.tmp_name("fi");
                    if full_contracts {
                        lines.push(Self::line(depth, &format!("int64_t {} = 0;", itmp)));
                        lines.push(Self::line(depth, &format!("(void){};", itmp)));
                    }
                    let first_tmp = if full_contracts {
                        // Loop bindings are in scope for invariants/decreases;
                        // declare them before the loop header so entry checks
                        // can reference them (initialized to zero).
                        if let Some(loc) = local {
                            let lty = self.local_type(*loc);
                            if lty != IrType::Unit && lty != IrType::Never {
                                let name = self.local_c_name(*loc);
                                let cty = self.c_type(lty);
                                let z = self.zero_value(lty);
                                lines.push(Self::line(depth, &format!("{} {} = {};", cty, name, z)));
                                lines.push(Self::line(depth, &format!("(void){};", name)));
                            }
                        }
                        if let Some(iloc) = index_local {
                            let ity = self.local_type(*iloc);
                            if ity != IrType::Unit && ity != IrType::Never {
                                let name = self.local_c_name(*iloc);
                                let cty = self.c_type(ity);
                                lines.push(Self::line(depth, &format!("{} {} = 0;", cty, name)));
                                lines.push(Self::line(depth, &format!("(void){};", name)));
                            }
                        }
                        match &contracts.decreases {
                            Some(dec) => Some(self.emit_decreases_decl(dec, depth, lines)),
                            None => None,
                        }
                    } else {
                        None
                    };
                    if full_contracts {
                        lines.push(Self::line(depth, "for (;;) {"));
                    } else {
                        lines.push(Self::line(
                            depth,
                            &format!(
                                "for (int64_t {} = 0; {} < {}; {}++) {{",
                                itmp, itmp, ltmp, itmp
                            ),
                        ));
                    }
                    if full_contracts {
                        self.emit_loop_invariant_checks(&contracts.invariants, depth + 1, lines);
                        if let (Some(dec), Some(first)) = (&contracts.decreases, &first_tmp) {
                            self.emit_decreases_entry(dec, first, depth + 1, lines);
                        }
                        lines.push(Self::line(
                            depth + 1,
                            &format!("if (!({} < {})) break;", itmp, ltmp),
                        ));
                    }
                    if let Some(loc) = local {
                        let lty = self.local_type(*loc);
                        if lty != IrType::Unit && lty != IrType::Never {
                            let name = self.local_c_name(*loc);
                            let cty = self.c_type(lty);
                            if !full_contracts {
                                lines.push(Self::line(depth + 1, &format!("{} {};", cty, name)));
                            }
                            if matches!(lty, IrType::Ref(_)) || *by_ref {
                                if matches!(lty, IrType::Ref(_)) {
                                    lines.push(Self::line(
                                        depth + 1,
                                        &format!("{} = (void *)({} + (size_t){} * (size_t){}u);", name, dtmp, itmp, info.elem_size),
                                    ));
                                } else {
                                    lines.push(Self::line(
                                        depth + 1,
                                        &format!("memcpy(&{}, {} + (size_t){} * (size_t){}u, sizeof {});", name, dtmp, itmp, info.elem_size, name),
                                    ));
                                }
                            } else {
                                lines.push(Self::line(
                                    depth + 1,
                                    &format!(
                                        "memcpy(&{}, {} + (size_t){} * (size_t){}u, sizeof {});",
                                        name, dtmp, itmp, info.elem_size, name
                                    ),
                                ));
                            }
                            lines.push(Self::line(depth + 1, &format!("(void){};", name)));
                        }
                    }
                    if let Some(iloc) = index_local {
                        let ity = self.local_type(*iloc);
                        if ity != IrType::Unit && ity != IrType::Never {
                            let name = self.local_c_name(*iloc);
                            let cty = self.c_type(ity);
                            if full_contracts {
                                lines.push(Self::line(
                                    depth + 1,
                                    &format!("{} = ({}){};", name, cty, itmp),
                                ));
                            } else {
                                lines.push(Self::line(
                                    depth + 1,
                                    &format!("{} {} = ({}){};", cty, name, cty, itmp),
                                ));
                            }
                            lines.push(Self::line(depth + 1, &format!("(void){};", name)));
                        }
                    }
                    if full_contracts {
                        let cont_label = self.tmp_name("cont");
                        self.continue_labels.push(Some(cont_label.clone()));
                        self.emit_loop_body(body, depth + 1, lines);
                        self.continue_labels.pop();
                        lines.push(Self::line(depth + 1, &format!("if (0) goto {};", cont_label)));
                        lines.push(Self::line(depth + 1, &format!("{}: ;", cont_label)));
                        lines.push(Self::line(depth + 1, &format!("{}++;", itmp)));
                        if let Some(iloc) = index_local {
                            let ity = self.local_type(*iloc);
                            if ity != IrType::Unit && ity != IrType::Never {
                                let name = self.local_c_name(*iloc);
                                let cty = self.c_type(ity);
                                lines.push(Self::line(
                                    depth + 1,
                                    &format!("{} = ({}){};", name, cty, itmp),
                                ));
                            }
                        }
                        if let Some(dec) = &contracts.decreases {
                            self.emit_decreases_next(dec, depth + 1, lines);
                        }
                    } else {
                        self.continue_labels.push(None);
                        self.emit_loop_body(body, depth + 1, lines);
                        self.continue_labels.pop();
                    }
                    lines.push(Self::line(depth, "}"));
                }
            }
            IrStmt::Loop { body, span } => {
                let _ = span;
                lines.push(Self::line(depth, "for (;;) {"));
                self.continue_labels.push(None);
                self.emit_loop_body(body, depth + 1, lines);
                self.continue_labels.pop();
                lines.push(Self::line(depth, "}"));
            }
            IrStmt::Break { .. } => {
                self.emit_loop_jump_restores(depth, lines);
                lines.push(Self::line(depth, "break;"));
            }
            IrStmt::Continue { .. } => {
                self.emit_loop_jump_restores(depth, lines);
                if let Some(Some(label)) = self.continue_labels.last().cloned() {
                    lines.push(Self::line(depth, &format!("goto {};", label)));
                } else {
                    lines.push(Self::line(depth, "continue;"));
                }
            }
            IrStmt::Defer { id, body, span } => {
                let _ = (id, span);
                if self.defer_scopes.is_empty() {
                    self.defer_scopes.push(Vec::new());
                }
                if let Some(top) = self.defer_scopes.last_mut() {
                    top.push((*id, body.clone()));
                }
            }
            IrStmt::Guard { pat, scrut, else_block, span } => {
                let _ = span;
                let sv = self.emit_expr(scrut, depth);
                lines.extend(sv.pre);
                let scty = self.c_type(scrut.ty);
                let sname = self.tmp_name("gscrut");
                lines.push(Self::line(depth, &format!("{scty} {sname} = {};", sv.code)));
                lines.push(Self::line(depth, &format!("(void){sname};")));
                let mut ids = Vec::new();
                self.collect_pat_locals(pat, &mut ids);
                for id in ids {
                    let lty = self.local_type(id);
                    if lty != IrType::Unit && lty != IrType::Never {
                        let name = self.local_c_name(id);
                        let z = self.zero_value(lty);
                        lines.push(Self::line(depth, &format!("{} {} = {};", self.c_type(lty), name, z)));
                        lines.push(Self::line(depth, &format!("(void){};", name)));
                    }
                }
                let cond = self.pat_cond(pat, &sname, scrut.ty, 0);
                lines.push(Self::line(depth, &format!("if ({}) {{", cond)));
                let mut assign_lines = Vec::new();
                self.emit_pattern_assign(pat, &sname, scrut.ty, 0, depth + 1, &mut assign_lines);
                lines.extend(assign_lines);
                lines.push(Self::line(depth, "} else {"));
                self.emit_block(else_block, depth + 1, lines);
                if let Some(t) = &else_block.tail {
                    let tv = self.emit_expr(t, depth + 1);
                    lines.extend(tv.pre);
                    if !tv.code.is_empty() {
                        lines.push(Self::line(depth + 1, &format!("(void)({});", tv.code)));
                    }
                }
                lines.push(Self::line(depth, "}"));
            }
            IrStmt::GuardCond { cond, else_block, span } => {
                let _ = span;
                let cv = self.emit_expr(cond, depth);
                lines.extend(cv.pre);
                let ctmp = self.tmp_name("gcond");
                lines.push(Self::line(depth, &format!("bool {} = ({});", ctmp, cv.code)));
                lines.push(Self::line(depth, &format!("if (!({})) {{", ctmp)));
                if let Some(eb) = else_block {
                    let saves = self.emit_block_enter(eb, depth + 1, lines);
                    if let Some(t) = &eb.tail {
                        let tv = self.emit_expr(t, depth + 1);
                        lines.extend(tv.pre);
                        if !tv.code.is_empty() {
                            lines.push(Self::line(depth + 1, &format!("(void)({});", tv.code)));
                        }
                    }
                    self.emit_block_exit(saves, depth + 1, lines);
                } else {
                    lines.push(Self::line(depth + 1, "levy_plain_abort(__FILE__, __LINE__);"));
                }
                lines.push(Self::line(depth, "}"));
            }
            IrStmt::WhileLet { pat, scrut, body, contracts, span } => {
                let _ = span;
                let has_contracts = !contracts.invariants.is_empty() || contracts.decreases.is_some();
                let full_contracts = has_contracts && self.loop_contracts_active();
                let first_tmp = if full_contracts {
                    match &contracts.decreases {
                        Some(dec) => Some(self.emit_decreases_decl(dec, depth, lines)),
                        None => None,
                    }
                } else {
                    None
                };
                lines.push(Self::line(depth, "for (;;) {"));
                let d = depth + 1;
                if full_contracts {
                    self.emit_loop_invariant_checks(&contracts.invariants, d, lines);
                    if let (Some(dec), Some(first)) = (&contracts.decreases, &first_tmp) {
                        self.emit_decreases_entry(dec, first, d, lines);
                    }
                }
                let sv = self.emit_expr(scrut, d);
                lines.extend(sv.pre);
                let scty = self.c_type(scrut.ty);
                let sname = self.tmp_name("wscrut");
                lines.push(Self::line(d, &format!("{scty} {sname} = {};", sv.code)));
                lines.push(Self::line(d, &format!("(void){sname};")));
                let cond = self.pat_cond(pat, &sname, scrut.ty, 0);
                lines.push(Self::line(d, &format!("if (!({})) break;", cond)));
                let mut bind_lines = Vec::new();
                self.emit_pattern_binds(pat, &sname, scrut.ty, 0, d, &mut bind_lines);
                lines.extend(bind_lines);
                if full_contracts {
                    let cont_label = self.tmp_name("cont");
                    self.continue_labels.push(Some(cont_label.clone()));
                    self.emit_loop_body(body, d, lines);
                    self.continue_labels.pop();
                    lines.push(Self::line(d, &format!("if (0) goto {};", cont_label)));
                    lines.push(Self::line(d, &format!("{}: ;", cont_label)));
                    if let Some(dec) = &contracts.decreases {
                        self.emit_decreases_next(dec, d, lines);
                    }
                } else {
                    self.continue_labels.push(None);
                    self.emit_loop_body(body, d, lines);
                    self.continue_labels.pop();
                }
                lines.push(Self::line(depth, "}"));
            }
            IrStmt::ContractCheck { id, cond, span } => {
                let _ = span;
                let gate = self.prog.contracts.get(*id as usize).map(|c| c.gate);
                if self.contract_check_active(gate) {
                    let cv = self.emit_check_expr(*id, cond, depth);
                    lines.extend(cv.pre);
                    lines.push(Self::line(depth, &format!("LEVY_CHECK({}u, ({}));", id, cv.code)));
                }
            }
            IrStmt::ContractSnapshot { local, init, span } => {
                let _ = span;
                if self.opts.contract_mode == ContractMode::Full {
                    let ty = self.local_type(*local);
                    let name = self.local_c_name(*local);
                    if ty != IrType::Unit && ty != IrType::Never {
                        let e = self.emit_pure_contract_expr(init, depth);
                        lines.extend(e.pre);
                        let val = self.convert_code(ty, init.ty, &e.code);
                        lines.push(Self::line(depth, &format!("{} {} = {};", self.c_type(ty), name, val)));
                        lines.push(Self::line(depth, &format!("(void){};", name)));
                    }
                }
            }
            IrStmt::Assert { id, cond, span } => {
                let _ = span;
                let cv = self.emit_pure_contract_expr(cond, depth);
                lines.extend(cv.pre);
                lines.push(Self::line(depth, &format!("if (LEVY_CONTRACT_UNLIKELY(!({}))) levy_contract_fail({}u);", cv.code, id)));
            }
        }
    }

    fn contract_check_active(&self, gate: Option<levy_ir::IrCheckGate>) -> bool {
        match (self.opts.contract_mode, gate) {
            (ContractMode::Off, _) => false,
            (ContractMode::Requires, Some(levy_ir::IrCheckGate::Requires)) => true,
            (ContractMode::Requires, _) => false,
            (ContractMode::Full, _) => true,
        }
    }

    fn emit_wrap_agg(
        &mut self,
        agg: u32,
        tag: u8,
        value: &IrExpr,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let kind = self.prog.aggregates.get(agg as usize).map(|a| a.kind.clone());
        let cname = self
            .prog
            .aggregates
            .get(agg as usize)
            .map(|a| a.c_name.clone())
            .unwrap_or_else(|| "levy_aggregate".to_string());
        let (po, niche) = match &kind {
            Some(IrAggKind::Optional { payload_offset, niche, .. }) => (*payload_offset, *niche),
            Some(IrAggKind::ErrorUnion { payload_offset, .. }) => (*payload_offset, false),
            _ => (8, false),
        };
        let tmp = self.tmp_name("wrap");
        pre.push(Self::line(depth, &format!("{cname} {tmp} = {{0}};")));
        if !niche {
            pre.push(Self::line(
                depth,
                &format!("levy_write_u8((unsigned char *)&{tmp}, (uint8_t){tag});"),
            ));
        }
        let vv = self.emit_expr(value, depth);
        pre.extend(vv.pre);
        if vv.ty == IrType::Unit || vv.ty == IrType::Never {
            if !vv.code.is_empty() {
                pre.push(Self::line(depth, &format!("(void)({});", vv.code)));
            }
        } else {
            let vtmp = self.tmp_name("wv");
            pre.push(Self::line(depth, &format!("{} {} = ({});", self.c_type(vv.ty), vtmp, vv.code)));
            pre.push(Self::line(
                depth,
                &format!("memcpy((unsigned char *)&{tmp} + {po}, &{vtmp}, sizeof {vtmp});"),
            ));
            pre.push(Self::line(depth, &format!("(void){vtmp};")));
        }
        pre.push(Self::line(depth, &format!("(void){tmp};")));
        tmp
    }

    fn emit_extract_payload(
        &mut self,
        src: &str,
        payload_ty: IrType,
        off: u64,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        if payload_ty == IrType::Unit || payload_ty == IrType::Never {
            return String::new();
        }
        let tmp = self.tmp_name("pay");
        let cty = self.c_type(payload_ty);
        pre.push(Self::line(depth, &format!("{cty} {tmp};")));
        pre.push(Self::line(
            depth,
            &format!(
                "memcpy(&{tmp}, ((const unsigned char *)&{src}) + {off}, sizeof {tmp});"
            ),
        ));
        tmp
    }

    fn emit_unwrap_failure_format(
        &mut self,
        res: &str,
        payload_ty: IrType,
        payload_off: u64,
        is_optional: bool,
        depth: usize,
        pre: &mut Vec<String>,
    ) {
        let buf = self.tmp_name("ubuf");
        pre.push(Self::line(depth, &format!("char {buf}[1024];")));
        pre.push(Self::line(depth, &format!("{buf}[0] = '\\0';")));
        pre.push(Self::line(
            depth,
            &format!("levy_builder levy_ub = {{ NULL, NULL, {buf}, sizeof {buf}, 0 }}; levy_builder *b = &levy_ub;"),
        ));
        pre.push(Self::line(
            depth,
            "levy_b_append_lit(b, \"unwrap failed: \");",
        ));
        if is_optional {
            pre.push(Self::line(
                depth,
                "levy_b_append_lit(b, \"null optional\");",
            ));
        } else {
            let mut fmt_code = String::new();
            self.fmt_value_stmts(
                payload_ty,
                &format!("&{res}"),
                payload_off,
                &mut fmt_code,
                "    ",
            );
            let pad = " ".repeat(depth * 4);
            for ln in fmt_code.lines() {
                if !ln.trim().is_empty() {
                    pre.push(format!("{pad}{}", ln.trim_start()));
                }
            }
        }
        let msg = self.tmp_name("umsg");
        pre.push(Self::line(
            depth,
            &format!(
                "levy_slice {msg} = {{ (void *){buf}, (int64_t)b->pos }};"
            ),
        ));
        pre.push(Self::line(depth, &format!("(void){msg};")));
        pre.push(Self::line(
            depth,
            &format!("levy_runtime_abort({msg}, __FILE__, __LINE__);"),
        ));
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
            IrExprKind::Move(inner) => {
                let ev = self.emit_expr(inner, depth);
                pre.extend(ev.pre);
                if let IrExprKind::Local(id) = &inner.kind {
                    let name = self.local_c_name(*id);
                    let cty = self.c_type(ev.ty);
                    let tmp = self.tmp_name("mv");
                    pre.push(Self::line(depth, &format!("{} {} = ({});", cty, tmp, ev.code)));
                    if self.cur_fn_is_thread
                        && self.local_map.get(id).map(|l| l.is_param).unwrap_or(false)
                    {
                        if let Some(kind) = self.local_endpoint_kind(*id) {
                            pre.push(Self::line(
                                depth,
                                &format!("levy_q_retain_kind({}, {});", tmp, kind),
                            ));
                        }
                    }
                    pre.push(Self::line(depth, &format!("{} = NULL;", name)));
                    pre.push(Self::line(depth, &format!("(void){};", tmp)));
                    tmp
                } else {
                    ev.code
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
                        if self.in_refinement && e.ty.is_signed() {
                            format!("levy_wrap_neg_{}({})", type_suffix(e.ty), inner.code)
                        } else {
                            c_unary_neg(&inner.code, e.ty)
                        }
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
                        UnaryOp::Neg => {
                            if self.in_refinement && e.ty.is_signed() {
                                format!("levy_wrap_neg_{}({})", type_suffix(e.ty), inner.code)
                            } else {
                                c_unary_neg(&inner.code, e.ty)
                            }
                        }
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
            IrExprKind::MinMax { is_max, lhs, rhs } => {
                let l = self.emit_expr(lhs, depth);
                pre.extend(l.pre);
                let lt = l.ty;
                let ltmp = self.tmp_name("mm_l");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = ({});", self.c_type(lt), ltmp, l.code),
                ));
                let r = self.emit_expr(rhs, depth);
                pre.extend(r.pre);
                let rt = r.ty;
                let rtmp = self.tmp_name("mm_r");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = ({});", self.c_type(rt), rtmp, r.code),
                ));
                let lconv = self.convert_code(e.ty, lt, &ltmp);
                let rconv = self.convert_code(e.ty, rt, &rtmp);
                let cmp = if *is_max { ">" } else { "<" };
                format!("(({}) {} ({}) ? ({}) : ({}))", lconv, cmp, rconv, lconv, rconv)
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
            IrExprKind::Call { def_id, args, dst_stack } => {
                if let Some((params, ret, symbol)) = self
                    .prog
                    .function_by_def(*def_id)
                    .and_then(|f| {
                        if f.linkage.is_extern() {
                            Some((
                                f.params.iter().map(|p| p.ty).collect::<Vec<_>>(),
                                f.ret,
                                f.linkage.symbol().unwrap_or("").to_string(),
                            ))
                        } else {
                            None
                        }
                    })
                {
                    let code = self.emit_extern_call(&params, &symbol, ret, args, depth, &mut pre);
                    return Emit { pre, code, ty: e.ty };
                }
                let mut arg_codes = Vec::new();
                for a in args {
                    let av = self.emit_expr(a, depth);
                    pre.extend(av.pre);
                    if av.ty == IrType::Unit || av.ty == IrType::Never {
                        if !av.code.is_empty() {
                            pre.push(Self::line(depth, &format!("(void)({});", av.code)));
                        }
                        continue;
                    }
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
                if self.func_ret_stack.get(def_id).copied().unwrap_or(false) {
                    let sid = dst_stack.unwrap_or(levy_ir::RET_DST_STACK);
                    all.push(format!("(size_t)({})", self.stack_expr(sid)));
                }
                if e.ty == IrType::Unit || e.ty == IrType::Never {
                    pre.push(Self::line(depth, &format!("{}({});", cname, all.join(", "))));
                    self.emit_bail_check(depth, &mut pre);
                    String::new()
                } else {
                    let call = format!("{}({})", cname, all.join(", "));
                    let tmp = self.tmp_name("callres");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = {};", self.c_type(e.ty), tmp, call),
                    ));
                    pre.push(Self::line(depth, &format!("(void){tmp};")));
                    self.emit_bail_check(depth, &mut pre);
                    tmp
                }
            }
            IrExprKind::Builtin { kind, args, stack } => {
                self.emit_builtin(*kind, args, *stack, e.ty, depth, &mut pre)
            }
            IrExprKind::If { cond, then_block, else_branch } => {
                self.emit_if_expr(cond, then_block, else_branch.as_deref(), e.ty, depth, &mut pre)
            }
            IrExprKind::Block(b) => {
                let saves = self.emit_block_enter(b, depth, &mut pre);
                let result = if let Some(tail) = &b.tail {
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
                };
                let mut exit_lines = Vec::new();
                self.emit_block_exit(saves, depth, &mut exit_lines);
                pre.extend(exit_lines);
                result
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
                if let Some((data, len, _info)) = self.emit_base_parts(base, depth, &mut pre) {
                    pre.push(Self::line(depth, &format!("(void)({});", data)));
                    format!("((int64_t)({}))", len)
                } else {
                    let bv = self.emit_expr(base, depth);
                    pre.extend(bv.pre);
                    let _ = bv.code;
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
            IrExprKind::PoolNew { agg: _, elem_size: _, stack } => {
                let cname = self.c_type(e.ty);
                let tmp = self.tmp_name("pool");
                pre.push(Self::line(depth, &format!("{cname} {tmp} = {{0}};")));
                let sid = self.stack_expr(*stack);
                pre.push(Self::line(
                    depth,
                    &format!(
                        "levy_pool_init((unsigned char *)&{}, (int64_t)({}));",
                        tmp, sid
                    ),
                ));
                pre.push(Self::line(depth, &format!("(void){tmp};")));
                tmp
            }
            IrExprKind::PoolAlloc { pool, value, elem_size } => {
                let hdr = self.emit_header_ptr(pool, depth, &mut pre);
                let ev = self.emit_expr(value, depth);
                pre.extend(ev.pre);
                let htmp = self.tmp_name("palloc_h");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = {{0}};", self.c_type(e.ty), htmp),
                ));
                let val_ptr = if ev.ty == IrType::Unit || ev.ty == IrType::Never || *elem_size == 0 {
                    if !ev.code.is_empty() {
                        pre.push(Self::line(depth, &format!("(void)({});", ev.code)));
                    }
                    "NULL".to_string()
                } else {
                    let vtmp = self.tmp_name("palloc_v");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = {};", self.c_type(ev.ty), vtmp, ev.code),
                    ));
                    pre.push(Self::line(depth, &format!("(void){};", vtmp)));
                    format!("&{}", vtmp)
                };
                pre.push(Self::line(
                    depth,
                    &format!(
                        "levy_pool_alloc(ctx, (unsigned char *)({}), (unsigned char *)&{}, (const void *)({}), (size_t){}u, __FILE__, __LINE__);",
                        hdr, htmp, val_ptr, elem_size
                    ),
                ));
                htmp
            }
            IrExprKind::PoolGet { pool, handle, elem_size } => {
                let hdr = self.emit_header_ptr(pool, depth, &mut pre);
                let hv = self.emit_expr(handle, depth);
                pre.extend(hv.pre);
                let htmp = self.tmp_name("pget_h");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = {};", self.c_type(handle.ty), htmp, hv.code),
                ));
                pre.push(Self::line(depth, &format!("(void){};", htmp)));
                let ptr = self.tmp_name("pget_p");
                pre.push(Self::line(
                    depth,
                    &format!(
                        "void *{} = levy_pool_get((const unsigned char *)({}), (const unsigned char *)&{}, (size_t){}u);",
                        ptr, hdr, htmp, elem_size
                    ),
                ));
                let cname = self.c_type(e.ty);
                let out = self.tmp_name("pget_opt");
                let z = self.zero_value(e.ty);
                pre.push(Self::line(depth, &format!("{cname} {out} = {z};")));
                let po = match e.ty {
                    IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                        Some(IrAggKind::Optional { payload_offset, .. }) => *payload_offset,
                        _ => 8,
                    },
                    _ => 8,
                };
                pre.push(Self::line(depth, &format!("if ({} != NULL) {{", ptr)));
                pre.push(Self::line(
                    depth + 1,
                    &format!("levy_write_u8((unsigned char *)&{out}, (uint8_t)1);"),
                ));
                pre.push(Self::line(
                    depth + 1,
                    &format!("levy_write_cptr((unsigned char *)&{out} + {po}, {});", ptr),
                ));
                pre.push(Self::line(depth, "}"));
                out
            }
            IrExprKind::PoolValid { pool, handle, elem_size } => {
                let hdr = self.emit_header_ptr(pool, depth, &mut pre);
                let hv = self.emit_expr(handle, depth);
                pre.extend(hv.pre);
                let htmp = self.tmp_name("pvalid_h");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = {};", self.c_type(handle.ty), htmp, hv.code),
                ));
                pre.push(Self::line(depth, &format!("(void){};", htmp)));
                format!(
                    "levy_pool_valid((const unsigned char *)({}), (const unsigned char *)&{}, (size_t){}u)",
                    hdr, htmp, elem_size
                )
            }
            IrExprKind::PoolFree { pool, handle, elem_size } => {
                let hdr = self.emit_header_ptr(pool, depth, &mut pre);
                let hv = self.emit_expr(handle, depth);
                pre.extend(hv.pre);
                let htmp = self.tmp_name("pfree_h");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = {};", self.c_type(handle.ty), htmp, hv.code),
                ));
                pre.push(Self::line(depth, &format!("(void){};", htmp)));
                pre.push(Self::line(
                    depth,
                    &format!(
                        "(void)levy_pool_free((unsigned char *)({}), (const unsigned char *)&{}, (size_t){}u, true, __FILE__, __LINE__);",
                        hdr, htmp, elem_size
                    ),
                ));
                String::new()
            }
            IrExprKind::PoolTryFree { pool, handle, elem_size } => {
                let hdr = self.emit_header_ptr(pool, depth, &mut pre);
                let hv = self.emit_expr(handle, depth);
                pre.extend(hv.pre);
                let htmp = self.tmp_name("ptry_h");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = {};", self.c_type(handle.ty), htmp, hv.code),
                ));
                pre.push(Self::line(depth, &format!("(void){};", htmp)));
                format!(
                    "levy_pool_free((unsigned char *)({}), (const unsigned char *)&{}, (size_t){}u, false, __FILE__, __LINE__)",
                    hdr, htmp, elem_size
                )
            }
            IrExprKind::PoolClear { pool, elem_size } => {
                let hdr = self.emit_header_ptr(pool, depth, &mut pre);
                pre.push(Self::line(
                    depth,
                    &format!(
                        "levy_pool_clear((unsigned char *)({}), (size_t){}u);",
                        hdr, elem_size
                    ),
                ));
                String::new()
            }
            IrExprKind::Sizeof(n) => {
                format!("(({})(UINT64_C({})))", self.c_type(e.ty), n)
            }
            IrExprKind::Match { scrut, arms } => {
                self.emit_match(scrut, arms, e.ty, depth, &mut pre)
            }
            IrExprKind::Copy { expr, stack } => {
                self.emit_copy_value(expr, *stack, e.ty, depth, &mut pre)
            }
            IrExprKind::AddrOfPlace(place) => {
                let (ptr, _) = self.emit_place_ptr(place, depth, &mut pre);
                let tmp = self.tmp_name("addr");
                pre.push(Self::line(depth, &format!("void *{} = (void *)({});", tmp, ptr)));
                tmp
            }
            IrExprKind::AddrOfExpr { expr } => {
                let ev = self.emit_expr(expr, depth);
                pre.extend(ev.pre);
                if ev.ty == IrType::Unit || ev.ty == IrType::Never {
                    pre.push(Self::line(depth, &format!("(void)({});", ev.code)));
                    "NULL".to_string()
                } else {
                    let tmp = self.tmp_name("rval");
                    pre.push(Self::line(depth, &format!("{} {} = ({});", self.c_type(ev.ty), tmp, ev.code)));
                    let ptr = self.tmp_name("raddr");
                    pre.push(Self::line(depth, &format!("void *{} = (void *)&{};", ptr, tmp)));
                    ptr
                }
            }
            IrExprKind::Deref { expr } => {
                let ev = self.emit_expr(expr, depth);
                pre.extend(ev.pre);
                if e.ty == IrType::Unit || e.ty == IrType::Never {
                    if !ev.code.is_empty() {
                        pre.push(Self::line(depth, &format!("(void)({});", ev.code)));
                    }
                    String::new()
                } else {
                    let tmp = self.tmp_name("deref");
                    pre.push(Self::line(depth, &format!("{} {};", self.c_type(e.ty), tmp)));
                    pre.push(Self::line(depth, &format!("memcpy(&{}, (const void *)({}), sizeof {});", tmp, ev.code, tmp)));
                    tmp
                }
            }
            IrExprKind::DynArrayLit { agg, elems, stack } => {
                self.emit_dyn_lit(*agg, Some(elems), None, *stack, e.ty, depth, &mut pre)
            }
            IrExprKind::DynArrayRepeat { agg, value, count, stack } => {
                self.emit_dyn_lit(*agg, None, Some((value, *count)), *stack, e.ty, depth, &mut pre)
            }
            IrExprKind::ArrayPush { .. }
            | IrExprKind::ArrayAppend { .. }
            | IrExprKind::ArrayPop { .. }
            | IrExprKind::ArrayPopN { .. }
            | IrExprKind::ArrayTruncate { .. }
            | IrExprKind::ArrayClear { .. }
            | IrExprKind::ArrayReserve { .. }
            | IrExprKind::ArrayCapacity { .. }
            | IrExprKind::ArrayIsEmpty { .. }
            | IrExprKind::ArrayIndexOf { .. } => {
                self.emit_dyn_method(&e.kind, e.ty, depth, &mut pre)
            }
            IrExprKind::Some { agg, value } => {
                self.emit_wrap_agg(*agg, 1, value, depth, &mut pre)
            }
            IrExprKind::Null { .. } => self.zero_value(e.ty),
            IrExprKind::Ok { agg, value } => {
                self.emit_wrap_agg(*agg, 1, value, depth, &mut pre)
            }
            IrExprKind::Err { agg, value } => {
                self.emit_wrap_agg(*agg, 0, value, depth, &mut pre)
            }
            IrExprKind::Try { expr } => {
                let ev = self.emit_expr(expr, depth);
                pre.extend(ev.pre);
                let rtmp = self.tmp_name("trysrc");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = ({});", self.c_type(expr.ty), rtmp, ev.code),
                ));
                pre.push(Self::line(depth, &format!("(void){rtmp};")));
                let kind = match expr.ty {
                    IrType::Agg(i) => self.prog.aggregates.get(i as usize).map(|a| a.kind.clone()),
                    _ => None,
                };
                let mut out_code = String::new();
                match kind {
                    Some(IrAggKind::Optional { inner, payload_offset, niche, .. }) => {
                        let is_null = if niche {
                            format!("levy_read_u32((const unsigned char *)&{rtmp} + 12) == 0")
                        } else {
                            format!("levy_read_u8((const unsigned char *)&{rtmp}) == 0")
                        };
                        pre.push(Self::line(
                            depth,
                            &format!("if ({is_null}) {{"),
                        ));
                        if self.cur_ret == IrType::Unit || self.cur_ret == IrType::Never {
                            self.emit_cleanup_and_return(depth + 1, &mut pre, None, false);
                        } else {
                            let cty = self.c_type(self.cur_ret);
                            let z = self.zero_value(self.cur_ret);
                            let rr = self.tmp_name("optret");
                            pre.push(Self::line(depth + 1, &format!("{cty} {rr} = {z};")));
                            self.emit_cleanup_and_return(depth + 1, &mut pre, Some(rr.clone()), false);
                        }
                        pre.push(Self::line(depth, "}"));
                        if e.ty == IrType::Unit || e.ty == IrType::Never {
                            out_code = String::new();
                        } else {
                            let cty = self.c_type(e.ty);
                            let ot = self.tmp_name("tryval");
                            pre.push(Self::line(depth, &format!("{cty} {ot};")));
                            pre.push(Self::line(
                                depth,
                                &format!(
                                    "memcpy(&{ot}, ((const unsigned char *)&{rtmp}) + {payload_offset}, sizeof {ot});"
                                ),
                            ));
                            out_code = ot;
                        }
                        let _ = inner;
                    }
                    Some(IrAggKind::ErrorUnion { ok, err, payload_offset, .. }) => {
                        pre.push(Self::line(
                            depth,
                            &format!(
                                "if (levy_read_u8((const unsigned char *)&{rtmp}) != 1) {{"
                            ),
                        ));
                        if self.cur_ret == IrType::Unit || self.cur_ret == IrType::Never {
                            self.emit_cleanup_and_return(depth + 1, &mut pre, None, false);
                        } else {
                            let cty = self.c_type(self.cur_ret);
                            let z = self.zero_value(self.cur_ret);
                            let rr = self.tmp_name("errret");
                            pre.push(Self::line(depth + 1, &format!("{cty} {rr} = {z};")));
                            let rk = match self.cur_ret {
                                IrType::Agg(i) => self.prog.aggregates.get(i as usize).map(|a| a.kind.clone()),
                                _ => None,
                            };
                            if let Some(IrAggKind::ErrorUnion { payload_offset: rpo, err: _, err_size, .. }) = rk {
                                pre.push(Self::line(
                                    depth + 1,
                                    &format!("levy_write_u8((unsigned char *)&{rr}, (uint8_t)0);"),
                                ));
                                pre.push(Self::line(
                                    depth + 1,
                                    &format!(
                                        "memcpy((unsigned char *)&{rr} + {rpo}, ((const unsigned char *)&{rtmp}) + {payload_offset}, (size_t){err_size}u);"
                                    ),
                                ));
                            }
                            self.emit_cleanup_and_return(depth + 1, &mut pre, Some(rr.clone()), false);
                        }
                        pre.push(Self::line(depth, "}"));
                        if e.ty == IrType::Unit || e.ty == IrType::Never {
                            out_code = String::new();
                        } else {
                            let cty = self.c_type(e.ty);
                            let ot = self.tmp_name("tryval");
                            pre.push(Self::line(depth, &format!("{cty} {ot};")));
                            pre.push(Self::line(
                                depth,
                                &format!(
                                    "memcpy(&{ot}, ((const unsigned char *)&{rtmp}) + {payload_offset}, sizeof {ot});"
                                ),
                            ));
                            out_code = ot;
                        }
                        let _ = (ok, err);
                    }
                    _ => {}
                }
                out_code
            }
            IrExprKind::Bang { expr } => {
                let ev = self.emit_expr(expr, depth);
                pre.extend(ev.pre);
                let rtmp = self.tmp_name("bangs");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = ({});", self.c_type(expr.ty), rtmp, ev.code),
                ));
                pre.push(Self::line(depth, &format!("(void){rtmp};")));
                let kind = match expr.ty {
                    IrType::Agg(i) => self.prog.aggregates.get(i as usize).map(|a| a.kind.clone()),
                    _ => None,
                };
                let out_code = match kind {
                    Some(IrAggKind::Optional { inner, payload_offset, niche, .. }) => {
                        let is_null = if niche {
                            format!("levy_read_u32((const unsigned char *)&{rtmp} + 12) == 0")
                        } else {
                            format!("levy_read_u8((const unsigned char *)&{rtmp}) == 0")
                        };
                        pre.push(Self::line(
                            depth,
                            &format!("if ({is_null}) {{"),
                        ));
                        self.emit_unwrap_failure_format(&rtmp, inner, payload_offset, true, depth + 1, &mut pre);
                        pre.push(Self::line(depth, "}"));
                        self.emit_extract_payload(&rtmp, e.ty, payload_offset, depth, &mut pre)
                    }
                    Some(IrAggKind::ErrorUnion { ok, err, payload_offset, .. }) => {
                        pre.push(Self::line(
                            depth,
                            &format!(
                                "if (levy_read_u8((const unsigned char *)&{rtmp}) != 1) {{"
                            ),
                        ));
                        self.emit_unwrap_failure_format(&rtmp, err, payload_offset, false, depth + 1, &mut pre);
                        pre.push(Self::line(depth, "}"));
                        let _ = ok;
                        self.emit_extract_payload(&rtmp, e.ty, payload_offset, depth, &mut pre)
                    }
                    _ => rtmp.clone(),
                };
                out_code
            }
            IrExprKind::Coalesce { lhs, rhs } => {
                let ev = self.emit_expr(lhs, depth);
                pre.extend(ev.pre);
                let ltmp = self.tmp_name("coalesce_l");
                pre.push(Self::line(
                    depth,
                    &format!("{} {} = ({});", self.c_type(lhs.ty), ltmp, ev.code),
                ));
                pre.push(Self::line(depth, &format!("(void){ltmp};")));
                let is_result_unit = e.ty == IrType::Unit || e.ty == IrType::Never;
                let out = if is_result_unit {
                    String::new()
                } else {
                    let ot = self.tmp_name("coalesce_r");
                    let z = self.zero_value(e.ty);
                    pre.push(Self::line(depth, &format!("{} {} = {};", self.c_type(e.ty), ot, z)));
                    ot
                };
                let kind = match lhs.ty {
                    IrType::Agg(i) => self.prog.aggregates.get(i as usize).map(|a| a.kind.clone()),
                    _ => None,
                };
                let (payload_ty, po) = match &kind {
                    Some(IrAggKind::Optional { inner, payload_offset, .. }) => (*inner, *payload_offset),
                    Some(IrAggKind::ErrorUnion { ok, payload_offset, .. }) => (*ok, *payload_offset),
                    _ => (IrType::Unit, 8),
                };
                let _ = payload_ty;
                let present = match &kind {
                    Some(IrAggKind::Optional { niche: true, .. }) => {
                        format!("levy_read_u32((const unsigned char *)&{ltmp} + 12) != 0")
                    }
                    _ => format!("levy_read_u8((const unsigned char *)&{ltmp}) == 1"),
                };
                pre.push(Self::line(
                    depth,
                    &format!("if ({present}) {{"),
                ));
                if !is_result_unit {
                    pre.push(Self::line(
                        depth + 1,
                        &format!(
                            "memcpy(&{out}, ((const unsigned char *)&{ltmp}) + {po}, sizeof {out});"
                        ),
                    ));
                }
                pre.push(Self::line(depth, "} else {"));
                let rv = self.emit_expr(rhs, depth + 1);
                pre.extend(rv.pre);
                if !is_result_unit {
                    if rv.ty == IrType::Unit || rv.ty == IrType::Never {
                        // Diverging RHS already returned; nothing to assign.
                    } else {
                        let val = self.convert_code(e.ty, rv.ty, &rv.code);
                        let rt = self.tmp_name("coalesce_rhs");
                        pre.push(Self::line(depth + 1, &format!("{} {} = {};", self.c_type(e.ty), rt, val)));
                        pre.push(Self::line(depth + 1, &format!("{out} = {rt};")));
                    }
                } else if !rv.code.is_empty() {
                    pre.push(Self::line(depth + 1, &format!("(void)({});", rv.code)));
                }
                pre.push(Self::line(depth, "}"));
                out
            }
            IrExprKind::Bail { target_id, expr } => {
                let ev = self.emit_expr(expr, depth);
                pre.extend(ev.pre);
                if expr.ty == IrType::Unit || expr.ty == IrType::Never {
                    if !ev.code.is_empty() {
                        pre.push(Self::line(depth, &format!("(void)({});", ev.code)));
                    }
                    pre.push(Self::line(
                        depth,
                        &format!("levy_err_bail(ctx, {}, NULL, 0);", target_id),
                    ));
                } else {
                    let btmp = self.tmp_name("bailv");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", self.c_type(expr.ty), btmp, ev.code),
                    ));
                    pre.push(Self::line(depth, &format!("(void){btmp};")));
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "levy_err_bail(ctx, {}, &{}, sizeof {});",
                            target_id, btmp, btmp
                        ),
                    ));
                }
                self.emit_bail_check(depth, &mut pre);
                if self.cur_ret == IrType::Unit || self.cur_ret == IrType::Never {
                    self.emit_cleanup_and_return(depth, &mut pre, None, true);
                } else {
                    let z = self.zero_value(self.cur_ret);
                    let rr = self.tmp_name("bailret");
                    pre.push(Self::line(depth, &format!("{} {} = {};", self.c_type(self.cur_ret), rr, z)));
                    self.emit_cleanup_and_return(depth, &mut pre, Some(rr.clone()), true);
                }
                "0".to_string()
            }
            IrExprKind::JumpReturn { expr } => {
                let ret_ty = self.cur_ret;
                let unit_ret = ret_ty == IrType::Unit || ret_ty == IrType::Never;
                let mut ret_tmp: Option<String> = None;
                if let Some(x) = expr {
                    let ev = self.emit_expr(x, depth);
                    pre.extend(ev.pre);
                    if !unit_ret {
                        let val = if ev.ty == IrType::Unit || ev.ty == IrType::Never {
                            self.zero_value(ret_ty)
                        } else {
                            self.convert_code(ret_ty, ev.ty, &ev.code)
                        };
                        let rr = self.tmp_name("jret");
                        pre.push(Self::line(depth, &format!("{} {} = {};", self.c_type(ret_ty), rr, val)));
                        ret_tmp = Some(rr);
                    } else if !ev.code.is_empty() {
                        pre.push(Self::line(depth, &format!("(void)({});", ev.code)));
                    }
                } else if !unit_ret {
                    let z = self.zero_value(ret_ty);
                    let rr = self.tmp_name("jret");
                    pre.push(Self::line(depth, &format!("{} {} = {};", self.c_type(ret_ty), rr, z)));
                    ret_tmp = Some(rr);
                }
                self.emit_cleanup_and_return(depth, &mut pre, ret_tmp, false);
                "0".to_string()
            }
            IrExprKind::JumpBreak => {
                self.emit_loop_jump_restores(depth, &mut pre);
                pre.push(Self::line(depth, "break;"));
                "0".to_string()
            }
            IrExprKind::JumpContinue => {
                self.emit_loop_jump_restores(depth, &mut pre);
                if let Some(Some(label)) = self.continue_labels.last().cloned() {
                    pre.push(Self::line(depth, &format!("goto {};", label)));
                } else {
                    pre.push(Self::line(depth, "continue;"));
                }
                "0".to_string()
            }
            IrExprKind::Quant { is_forall, var, lo, hi, hi_inclusive, body } => {
                self.emit_quant(*is_forall, *var, lo, hi, *hi_inclusive, body, depth, &mut pre)
            }
            IrExprKind::Global { def_id } => {
                if e.ty == IrType::Unit || e.ty == IrType::Never {
                    String::new()
                } else if let Some(field) = self.global_field(*def_id).map(|s| s.to_string()) {
                    format!("(((levy_globals *)ctx->globals)->{})", field)
                } else {
                    self.zero_value(e.ty)
                }
            }
            IrExprKind::QueueNew { q, bounded, split } => {
                let elem_size = self
                    .prog
                    .queue_types
                    .get(*q as usize)
                    .map(|qt| qt.elem_size)
                    .unwrap_or(0);
                let cap = if let Some(be) = bounded {
                    let bv = self.emit_expr(be, depth);
                    pre.extend(bv.pre);
                    let ctmp = self.tmp_name("qcap");
                    pre.push(Self::line(
                        depth,
                        &format!("int64_t {} = (int64_t)({});", ctmp, bv.code),
                    ));
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "if ({} <= 0) levy_abort_with_message(\"queue capacity must be positive\");",
                            ctmp
                        ),
                    ));
                    ctmp
                } else {
                    "INT64_C(-1)".to_string()
                };
                let qtmp = self.tmp_name("qnew");
                let func = if *split { "levy_q_new_split" } else { "levy_q_new" };
                pre.push(Self::line(
                    depth,
                    &format!(
                        "levy_queue *{} = {}((size_t){}u, {}, __FILE__, __LINE__);",
                        qtmp, func, elem_size, cap
                    ),
                ));
                if *split {
                    self.emit_queue_pair(e.ty, &qtmp, depth, &mut pre)
                } else {
                    qtmp
                }
            }
            IrExprKind::QueueOp { base, op, arg, elem, stack } => {
                let bv = self.emit_expr(base, depth);
                pre.extend(bv.pre);
                let qtmp = self.tmp_name("q");
                pre.push(Self::line(
                    depth,
                    &format!("levy_queue *{} = (levy_queue *)({}); (void){};", qtmp, bv.code, qtmp),
                ));
                let sid_str = self.stack_expr(*stack);
                match op {
                    QueueOpKind::Put => {
                        let av = match arg {
                            Some(a) => self.emit_expr(a, depth),
                            None => Emit { pre: Vec::new(), code: self.zero_value(*elem), ty: *elem },
                        };
                        pre.extend(av.pre);
                        if *elem == IrType::Unit || *elem == IrType::Never {
                            let z = self.tmp_name("qitem");
                            pre.push(Self::line(depth, &format!("unsigned char {} = 0; (void){};", z, z)));
                            if !av.code.is_empty() {
                                pre.push(Self::line(depth, &format!("(void)({});", av.code)));
                            }
                            let ok = self.tmp_name("qput");
                            pre.push(Self::line(depth, &format!("bool {} = levy_qput({}, &{});", ok, qtmp, z)));
                            ok
                        } else {
                            let vty = self.c_type(*elem);
                            let vtmp = self.tmp_name("qitem");
                            let val = self.convert_code(*elem, av.ty, &av.code);
                            pre.push(Self::line(depth, &format!("{} {} = {};", vty, vtmp, val)));
                            pre.push(Self::line(depth, &format!("(void){};", vtmp)));
                            let ok = self.tmp_name("qput");
                            if self.type_contains_dyn(*elem) {
                                if let Some(hid) = self.flat_id(*elem) {
                                    let sz = self.tmp_name("fsz");
                                    let buf = self.tmp_name("fbuf");
                                    let end = self.tmp_name("fend");
                                    pre.push(Self::line(depth, &format!("size_t {} = levy_flat_size_{}(&{});", sz, hid, vtmp)));
                                    pre.push(Self::line(depth, &format!("unsigned char *{} = (unsigned char *)malloc({} == 0u ? 1u : {});", buf, sz, sz)));
                                    pre.push(Self::line(depth, &format!("if (!{}) levy_abort_with_message(\"out of memory serializing queue item\");", buf)));
                                    pre.push(Self::line(depth, &format!("unsigned char *{} = levy_flat_pack_{}(&{}, {});", end, hid, vtmp, buf)));
                                    pre.push(Self::line(depth, &format!("bool {} = levy_qput_bytes({}, {}, (size_t)({} - {}));", ok, qtmp, buf, end, buf)));
                                    pre.push(Self::line(depth, &format!("(void){}; free({});", end, buf)));
                                    ok
                                } else {
                                    pre.push(Self::line(depth, &format!("bool {} = false;", ok)));
                                    ok
                                }
                            } else {
                                pre.push(Self::line(
                                    depth,
                                    &format!("bool {} = levy_qput({}, &{});", ok, qtmp, vtmp),
                                ));
                                ok
                            }
                        }
                    }
                    QueueOpKind::Get => {
                        if *elem == IrType::Unit || *elem == IrType::Never {
                            let z = self.tmp_name("qitem");
                            pre.push(Self::line(depth, &format!("unsigned char {} = 0;", z)));
                            pre.push(Self::line(depth, &format!("levy_qget({}, &{});", qtmp, z)));
                            pre.push(Self::line(depth, &format!("(void){};", z)));
                            String::new()
                        } else {
                            let vty = self.c_type(*elem);
                            let out = self.tmp_name("qgetv");
                            let z = self.zero_value(*elem);
                            if self.type_contains_dyn(*elem) {
                                if let Some(hid) = self.flat_id(*elem) {
                                    let raw = self.tmp_name("qraw");
                                    let rlen = self.tmp_name("qrlen");
                                    let cur = self.tmp_name("qcur");
                                    pre.push(Self::line(depth, &format!("{} {} = {};", vty, out, z)));
                                    pre.push(Self::line(depth, &format!("unsigned char *{} = NULL; size_t {} = 0u;", raw, rlen)));
                                    pre.push(Self::line(depth, &format!("levy_qget_bytes({}, (void **)&{}, &{});", qtmp, raw, rlen)));
                                    pre.push(Self::line(depth, &format!("const unsigned char *{} = (const unsigned char *){};", cur, raw)));
                                    pre.push(Self::line(depth, &format!("levy_flat_unpack_{}(ctx, &{}, &{}, (int64_t)({}));", hid, out, cur, sid_str)));
                                    pre.push(Self::line(depth, &format!("free({}); (void){}; (void){};", raw, rlen, cur)));
                                }
                            } else {
                                pre.push(Self::line(depth, &format!("{} {} = {};", vty, out, z)));
                                pre.push(Self::line(depth, &format!("levy_qget({}, &{});", qtmp, out)));
                            }
                            out
                        }
                    }
                    QueueOpKind::Poll | QueueOpKind::GetTimeout => {
                        let is_timeout = matches!(op, QueueOpKind::GetTimeout);
                        let ms = if is_timeout {
                            let mv = match arg {
                                Some(a) => self.emit_expr(a, depth),
                                None => Emit { pre: Vec::new(), code: "0".to_string(), ty: IrType::I64 },
                            };
                            pre.extend(mv.pre);
                            let mt = self.tmp_name("qms");
                            pre.push(Self::line(depth, &format!("int64_t {} = (int64_t)({});", mt, mv.code)));
                            Some(mt)
                        } else {
                            None
                        };
                        let (inner, po) = match e.ty {
                            IrType::Agg(i) => match self.prog.aggregates.get(i as usize).map(|a| a.kind.clone()) {
                                Some(IrAggKind::Optional { inner, payload_offset, .. }) => (inner, payload_offset),
                                _ => (IrType::Unit, 8),
                            },
                            _ => (IrType::Unit, 8),
                        };
                        let cname = self.c_type(e.ty);
                        let out = self.tmp_name("qopt");
                        pre.push(Self::line(depth, &format!("{} {} = {{0}};", cname, out)));
                        let ok = self.tmp_name("qok");
                        if inner == IrType::Unit || inner == IrType::Never {
                            let pay = self.tmp_name("qpay");
                            pre.push(Self::line(depth, &format!("unsigned char {} = 0;", pay)));
                            if let Some(mt) = &ms {
                                pre.push(Self::line(depth, &format!("bool {} = levy_qget_timeout({}, &{}, {});", ok, qtmp, pay, mt)));
                            } else {
                                pre.push(Self::line(depth, &format!("bool {} = levy_qpoll({}, &{});", ok, qtmp, pay)));
                            }
                            pre.push(Self::line(depth, &format!("(void){};", pay)));
                        } else if self.type_contains_dyn(inner) {
                            let hid = self.flat_id(inner).unwrap_or(0);
                            let raw = self.tmp_name("qraw");
                            let rlen = self.tmp_name("qrlen");
                            let cur = self.tmp_name("qcur");
                            pre.push(Self::line(depth, &format!("unsigned char *{} = NULL; size_t {} = 0u;", raw, rlen)));
                            if let Some(mt) = &ms {
                                pre.push(Self::line(depth, &format!("bool {} = levy_qget_timeout_bytes({}, (void **)&{}, &{}, {});", ok, qtmp, raw, rlen, mt)));
                            } else {
                                pre.push(Self::line(depth, &format!("bool {} = levy_qpoll_bytes({}, (void **)&{}, &{});", ok, qtmp, raw, rlen)));
                            }
                            pre.push(Self::line(depth, &format!("if ({}) {{", ok)));
                            pre.push(Self::line(depth + 1, &format!("levy_write_u8((unsigned char *)&{} + 0, (uint8_t)1);", out)));
                            pre.push(Self::line(depth + 1, &format!("const unsigned char *{} = (const unsigned char *){};", cur, raw)));
                            pre.push(Self::line(depth + 1, &format!("levy_flat_unpack_{}(ctx, (unsigned char *)&{} + {}, &{}, (int64_t)({}));", hid, out, po, cur, sid_str)));
                            pre.push(Self::line(depth + 1, &format!("free({}); (void){};", raw, cur)));
                            pre.push(Self::line(depth, "}"));
                            pre.push(Self::line(depth, &format!("(void){}; (void){};", rlen, ok)));
                            pre.push(Self::line(depth, &format!("(void){};", out)));
                            return Emit { pre, code: out, ty: e.ty };
                        } else {
                            let ity = self.c_type(inner);
                            let pay = self.tmp_name("qpay");
                            let iz = self.zero_value(inner);
                            pre.push(Self::line(depth, &format!("{} {} = {};", ity, pay, iz)));
                            if let Some(mt) = &ms {
                                pre.push(Self::line(depth, &format!("bool {} = levy_qget_timeout({}, &{}, {});", ok, qtmp, pay, mt)));
                            } else {
                                pre.push(Self::line(depth, &format!("bool {} = levy_qpoll({}, &{});", ok, qtmp, pay)));
                            }
                            pre.push(Self::line(
                                depth,
                                &format!(
                                    "if ({}) memcpy((unsigned char *)&{} + {}, &{}, sizeof {});",
                                    ok, out, po, pay, pay
                                ),
                            ));
                            pre.push(Self::line(depth, &format!("(void){};", pay)));
                        }
                        pre.push(Self::line(
                            depth,
                            &format!(
                                "if ({}) levy_write_u8((unsigned char *)&{}, (uint8_t)1);",
                                ok, out
                            ),
                        ));
                        pre.push(Self::line(depth, &format!("(void){};", out)));
                        out
                    }
                    QueueOpKind::Limit => {
                        let nv = match arg {
                            Some(a) => self.emit_expr(a, depth),
                            None => Emit { pre: Vec::new(), code: "0".to_string(), ty: IrType::I64 },
                        };
                        pre.extend(nv.pre);
                        let nt = self.tmp_name("qlim");
                        pre.push(Self::line(depth, &format!("int64_t {} = (int64_t)({});", nt, nv.code)));
                        pre.push(Self::line(
                            depth,
                            &format!("if ({} <= 0) levy_abort_with_message(\"queue limit must be positive\");", nt),
                        ));
                        pre.push(Self::line(depth, &format!("levy_qlimit({}, (size_t){});", qtmp, nt)));
                        String::new()
                    }
                    QueueOpKind::Len => {
                        let out = self.tmp_name("qlen");
                        pre.push(Self::line(depth, &format!("int64_t {} = levy_qlen({});", out, qtmp)));
                        out
                    }
                    QueueOpKind::Sender => {
                        pre.push(Self::line(depth, &format!("levy_q_retain_kind({}, 1);", qtmp)));
                        qtmp
                    }
                    QueueOpKind::Receiver => {
                        pre.push(Self::line(depth, &format!("levy_q_retain_kind({}, 2);", qtmp)));
                        qtmp
                    }
                    QueueOpKind::Split => {
                        pre.push(Self::line(depth, &format!("levy_q_retain_kind({}, 1);", qtmp)));
                        pre.push(Self::line(depth, &format!("levy_q_retain_kind({}, 2);", qtmp)));
                        self.emit_queue_pair(e.ty, &qtmp, depth, &mut pre)
                    }
                    QueueOpKind::Close => {
                        pre.push(Self::line(depth, &format!("levy_q_close({});", qtmp)));
                        String::new()
                    }
                }
            }
            IrExprKind::Spawn { def_id, contained, args } => {
                let target = self.prog.functions.iter().find(|f| f.def_id == *def_id).cloned();
                let Some(target) = target else {
                    return Emit { pre, code: "-1".to_string(), ty: e.ty };
                };
                let has_args = !target.params.is_empty();
                let st_var = self.tmp_name("thargs");
                if has_args {
                    pre.push(Self::line(
                        depth,
                        &format!("levy_thargs_{} {} = {{0}};", target.def_id, st_var),
                    ));
                }
                // Snapshot non-fixed Flat mutable globals synchronously in the
                // parent; the worker unpacks its private copy on its own stack.
                let dyn_globals = self.thread_dyn_globals(&target);
                let gsz_var = self.tmp_name("gsz");
                let gblob_var = self.tmp_name("gblob");
                let gcur_var = self.tmp_name("gcur");
                if !dyn_globals.is_empty() {
                    pre.push(Self::line(depth, &format!("size_t {} = 0u;", gsz_var)));
                    for (hid, field, _) in &dyn_globals {
                        pre.push(Self::line(
                            depth,
                            &format!(
                                "{} += levy_flat_size_{}(&(((levy_globals *)ctx->globals)->{}));",
                                gsz_var, hid, field
                            ),
                        ));
                    }
                    pre.push(Self::line(depth, &format!("unsigned char *{} = NULL;", gblob_var)));
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "if ({} > 0u) {{ {} = (unsigned char *)malloc({}); if (!{}) levy_abort_with_message(\"out of memory serializing worker globals\"); }}",
                            gsz_var, gblob_var, gsz_var, gblob_var
                        ),
                    ));
                    pre.push(Self::line(depth, &format!("unsigned char *{} = {};", gcur_var, gblob_var)));
                    for (hid, field, _) in &dyn_globals {
                        pre.push(Self::line(
                            depth,
                            &format!(
                                "{} = levy_flat_pack_{}(&(((levy_globals *)ctx->globals)->{}), {});",
                                gcur_var, hid, field, gcur_var
                            ),
                        ));
                    }
                    pre.push(Self::line(depth, &format!("(void){};", gcur_var)));
                }
                let mut handles: Vec<(String, i32)> = Vec::new();
                let mut arg_blobs: Vec<String> = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    let av = self.emit_expr(a, depth);
                    pre.extend(av.pre);
                    let pty = target.params.get(i).map(|p| p.ty).unwrap_or(a.ty);
                    if has_args && i < target.params.len() {
                        match pty {
                            IrType::Queue(_) | IrType::Sender(_) | IrType::Receiver(_) => {
                                let h = self.tmp_name("qh");
                                pre.push(Self::line(
                                    depth,
                                    &format!(
                                        "levy_queue *{} = (levy_queue *)({});",
                                        h, av.code
                                    ),
                                ));
                                pre.push(Self::line(
                                    depth,
                                    &format!("{}.a{} = {};", st_var, i, h),
                                ));
                                let kind = match pty {
                                    IrType::Queue(_) => 0,
                                    IrType::Sender(_) => 1,
                                    _ => 2,
                                };
                                handles.push((h, kind));
                            }
                            IrType::Unit | IrType::Never => {
                                if !av.code.is_empty() {
                                    pre.push(Self::line(depth, &format!("(void)({});", av.code)));
                                }
                            }
                            _ if self.type_contains_dyn(pty) => {
                                let val = self.convert_code(pty, av.ty, &av.code);
                                let cty = self.c_type(pty);
                                let vtmp = self.tmp_name("targv");
                                pre.push(Self::line(depth, &format!("{} {} = {};", cty, vtmp, val)));
                                pre.push(Self::line(depth, &format!("(void){};", vtmp)));
                                if let Some(hid) = self.flat_id(pty) {
                                    let asz = self.tmp_name("asz");
                                    let abuf = self.tmp_name("abuf");
                                    pre.push(Self::line(
                                        depth,
                                        &format!("size_t {} = levy_flat_size_{}(&{});", asz, hid, vtmp),
                                    ));
                                    pre.push(Self::line(
                                        depth,
                                        &format!(
                                            "unsigned char *{} = (unsigned char *)malloc({} == 0u ? 1u : {});",
                                            abuf, asz, asz
                                        ),
                                    ));
                                    pre.push(Self::line(
                                        depth,
                                        &format!("if (!{}) levy_abort_with_message(\"out of memory serializing thread argument\");", abuf),
                                    ));
                                    pre.push(Self::line(
                                        depth,
                                        &format!("(void)levy_flat_pack_{}(&{}, {});", hid, vtmp, abuf),
                                    ));
                                    pre.push(Self::line(
                                        depth,
                                        &format!("{}.a{}.data = {}; {}.a{}.len = {};", st_var, i, abuf, st_var, i, asz),
                                    ));
                                    arg_blobs.push(abuf);
                                }
                            }
                            _ => {
                                let val = self.convert_code(pty, av.ty, &av.code);
                                pre.push(Self::line(
                                    depth,
                                    &format!("{}.a{} = {};", st_var, i, val),
                                ));
                            }
                        }
                    } else if !av.code.is_empty() {
                        pre.push(Self::line(depth, &format!("(void)({});", av.code)));
                    }
                }
                let hs_var = self.tmp_name("qhs");
                if !handles.is_empty() {
                    pre.push(Self::line(
                        depth,
                        &format!("levy_qhandle {}[{}];", hs_var, handles.len()),
                    ));
                    for (i, (h, kind)) in handles.iter().enumerate() {
                        pre.push(Self::line(
                            depth,
                            &format!("{}.q = {}; {}.kind = {};", format!("{}[{}]", hs_var, i), h, format!("{}[{}]", hs_var, i), kind),
                        ));
                    }
                    pre.push(Self::line(depth, &format!("(void){};", hs_var)));
                }
                let arg_ptr = if has_args {
                    format!("&{}", st_var)
                } else {
                    "NULL".to_string()
                };
                let arg_sz = if has_args {
                    format!("sizeof({})", st_var)
                } else {
                    "0u".to_string()
                };
                let h_ptr = if handles.is_empty() { "NULL".to_string() } else { hs_var.clone() };
                let h_len = handles.len();
                let nstacks = self.prog.n_stacks.max(1);
                let thr = self.tmp_name("thr");
                let gblob_arg = if dyn_globals.is_empty() { "NULL".to_string() } else { gblob_var.clone() };
                let gsz_arg = if dyn_globals.is_empty() { "0u".to_string() } else { gsz_var.clone() };
                pre.push(Self::line(
                    depth,
                    &format!(
                        "int64_t {} = levy_thread_spawn_full_ex(levy_tramp_{}, (size_t){}u, {}, (size_t)({}), ctx->globals, sizeof(levy_globals), {}, (size_t)({}), {}, (size_t){}u, {});",
                        thr,
                        target.def_id,
                        nstacks + 1,
                        arg_ptr,
                        arg_sz,
                        gblob_arg,
                        gsz_arg,
                        h_ptr,
                        h_len,
                        if *contained { "true" } else { "false" }
                    ),
                ));
                if !dyn_globals.is_empty() {
                    pre.push(Self::line(depth, &format!("free({});", gblob_var)));
                }
                if !arg_blobs.is_empty() {
                    let frees: Vec<String> = arg_blobs
                        .iter()
                        .map(|b| format!("free({});", b))
                        .collect();
                    pre.push(Self::line(
                        depth,
                        &format!("if ({} < 0) {{ {} }}", thr, frees.join(" ")),
                    ));
                }
                thr
            }
            IrExprKind::ThreadWait { base, msg } => {
                let bv = self.emit_expr(base, depth);
                pre.extend(bv.pre);
                let idt = self.tmp_name("wtid");
                pre.push(Self::line(depth, &format!("int64_t {} = (int64_t)({});", idt, bv.code)));
                let ok = self.tmp_name("wok");
                if let Some(m) = msg {
                    let mv = self.emit_expr(m, depth);
                    pre.extend(mv.pre);
                    let mptr = self.tmp_name("wmsg");
                    pre.push(Self::line(
                        depth,
                        &format!("void *{} = (void *)({});", mptr, mv.code),
                    ));
                    pre.push(Self::line(
                        depth,
                        &format!("bool {} = levy_thread_wait_msg_ex({}, ctx, {});", ok, idt, mptr),
                    ));
                    pre.push(Self::line(depth, &format!("(void){};", mptr)));
                } else {
                    pre.push(Self::line(
                        depth,
                        &format!("bool {} = levy_thread_wait({});", ok, idt),
                    ));
                }
                ok
            }
        };
        Emit { pre, code, ty: e.ty }
    }

    fn emit_quant(
        &mut self,
        is_forall: bool,
        var: u32,
        lo: &IrExpr,
        hi: &IrExpr,
        hi_inclusive: bool,
        body: &IrExpr,
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let lo_v = self.emit_expr(lo, depth);
        pre.extend(lo_v.pre);
        let hi_v = self.emit_expr(hi, depth);
        pre.extend(hi_v.pre);
        let body_v = self.emit_expr(body, depth + 2);
        let cty = self.c_type(self.local_type(var));
        let vname = self.local_c_name(var);
        let qres = self.tmp_name("quant");
        let hi_tmp = self.tmp_name("qhi");
        let qb = self.tmp_name("qb");
        pre.push(Self::line(
            depth,
            &format!("bool {} = {};", qres, if is_forall { "true" } else { "false" }),
        ));
        pre.push(Self::line(depth, "{"));
        pre.push(Self::line(
            depth + 1,
            &format!("{} {} = ({})({});", cty, vname, cty, lo_v.code),
        ));
        pre.push(Self::line(
            depth + 1,
            &format!("{} {} = ({})({});", cty, hi_tmp, cty, hi_v.code),
        ));
        pre.push(Self::line(depth + 1, "for (;;) {"));
        let cmp = if hi_inclusive { "<=" } else { "<" };
        pre.push(Self::line(
            depth + 2,
            &format!("if (!({} {} {})) break;", vname, cmp, hi_tmp),
        ));
        let mut body_pre = body_v.pre;
        for ln in body_pre.drain(..) {
            pre.push(ln);
        }
        pre.push(Self::line(
            depth + 2,
            &format!("bool {} = ({});", qb, body_v.code),
        ));
        if is_forall {
            pre.push(Self::line(
                depth + 2,
                &format!("if (!{}) {{ {} = false; break; }}", qb, qres),
            ));
        } else {
            pre.push(Self::line(
                depth + 2,
                &format!("if ({}) {{ {} = true; break; }}", qb, qres),
            ));
        }
        if hi_inclusive {
            pre.push(Self::line(
                depth + 2,
                &format!("if ({} == {}) break;", vname, hi_tmp),
            ));
        }
        pre.push(Self::line(
            depth + 2,
            &format!("{} = ({})({} + 1);", vname, cty, vname),
        ));
        pre.push(Self::line(depth + 1, "}"));
        pre.push(Self::line(depth, "}"));
        qres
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
            let saves = self.emit_block_enter(then_block, depth + 1, pre);
            if let Some(t) = &then_block.tail {
                let tv = self.emit_expr(t, depth + 1);
                pre.extend(tv.pre);
                if !tv.code.is_empty() {
                    pre.push(Self::line(depth + 1, &format!("(void)({});", tv.code)));
                }
            }
            let mut then_exit = Vec::new();
            self.emit_block_exit(saves, depth + 1, &mut then_exit);
            pre.extend(then_exit);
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
            let saves = self.emit_block_enter(then_block, depth + 1, pre);
            if let Some(t) = &then_block.tail {
                let tv = self.emit_expr(t, depth + 1);
                pre.extend(tv.pre);
                let val = self.convert_code(ty, tv.ty, &tv.code);
                pre.push(Self::line(depth + 1, &format!("{} = {};", tmp, val)));
            }
            let mut then_exit = Vec::new();
            self.emit_block_exit(saves, depth + 1, &mut then_exit);
            pre.extend(then_exit);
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
            let saves = self.emit_block_enter(b, depth, pre);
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
            let mut exit_lines = Vec::new();
            self.emit_block_exit(saves, depth, &mut exit_lines);
            pre.extend(exit_lines);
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

    fn emit_fmt_append_args(
        &mut self,
        args: &[IrExpr],
        bvar: &str,
        depth: usize,
        pre: &mut Vec<String>,
    ) {
        for a in args {
            let is_char = matches!(a.kind, IrExprKind::Char(_));
            let av = self.emit_expr(a, depth);
            pre.extend(av.pre);
            if av.ty == IrType::Unit || av.ty == IrType::Never {
                pre.push(Self::line(
                    depth,
                    &format!("levy_b_append_lit(&{}, \"()\");", bvar),
                ));
                continue;
            }
            let tmp = self.tmp_name("sa");
            pre.push(Self::line(
                depth,
                &format!("{} {} = ({});", self.c_type(av.ty), tmp, av.code),
            ));
            let append = if is_char {
                format!("levy_b_append_char(&{}, (uint32_t){});", bvar, tmp)
            } else {
                match av.ty {
                    IrType::SliceU8 => format!("levy_b_append_slice(&{}, {});", bvar, tmp),
                    IrType::Bool => format!("levy_b_append_bool(&{}, {});", bvar, tmp),
                    IrType::F32 => format!("levy_b_append_f32(&{}, {});", bvar, tmp),
                    IrType::F64 => format!("levy_b_append_f64(&{}, {});", bvar, tmp),
                    t if t.is_signed() => {
                        format!("levy_b_append_i64(&{}, (int64_t){});", bvar, tmp)
                    }
                    t if t.is_unsigned() => {
                        format!("levy_b_append_u64(&{}, (uint64_t){});", bvar, tmp)
                    }
                    IrType::Agg(j) => format!("levy_fmt_agg_{}(&{}, &{});", j, bvar, tmp),
                    IrType::Unit | IrType::Never => {
                        format!("levy_b_append_lit(&{}, \"()\");", bvar)
                    }
                    _ => format!("levy_b_append_slice(&{}, {});", bvar, tmp),
                }
            };
            pre.push(Self::line(depth, &append));
        }
    }

    fn emit_builtin(
        &mut self,
        kind: BuiltinKind,
        args: &[IrExpr],
        stack: u32,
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
                let cname = self.c_type(ty);
                let tmp = self.tmp_name("sb");
                let bvar = self.tmp_name("sbld");
                let sid = self.stack_expr(stack);
                pre.push(Self::line(depth, &format!("{} {} = {{0}};", cname, tmp)));
                pre.push(Self::line(
                    depth,
                    &format!(
                        "levy_dyn_init(ctx, (unsigned char *)&{}, (size_t)1u, INT64_C(0), 1, (int64_t)({}), __FILE__, __LINE__);",
                        tmp, sid
                    ),
                ));
                pre.push(Self::line(
                    depth,
                    &format!(
                        "levy_builder {} = {{ ctx, (unsigned char *)&{}, NULL, 0u, 0 }};",
                        bvar, tmp
                    ),
                ));
                self.emit_fmt_append_args(args, &bvar, depth, pre);
                tmp
            }
            BuiltinKind::Format => {
                if let Some(first) = args.first() {
                    let hp = self.emit_header_ptr(first, depth, pre);
                    let bvar = self.tmp_name("fb");
                    pre.push(Self::line(
                        depth,
                        &format!(
                            "levy_builder {} = {{ ctx, (unsigned char *)({}), NULL, 0u, 0 }};",
                            bvar, hp
                        ),
                    ));
                    self.emit_fmt_append_args(&args[1..], &bvar, depth, pre);
                }
                String::new()
            }
            BuiltinKind::IoReadFile => {
                let mut p0 = String::new();
                if let Some(a) = args.first() {
                    let ev = self.emit_expr(a, depth);
                    pre.extend(ev.pre);
                    let t = self.tmp_name("path");
                    pre.push(Self::line(depth, &format!("levy_slice {} = ({});", t, ev.code)));
                    p0 = t;
                }
                let mut p1 = String::new();
                if let Some(a) = args.get(1) {
                    let ev = self.emit_expr(a, depth);
                    pre.extend(ev.pre);
                    let t = self.tmp_name("outhdr");
                    pre.push(Self::line(depth, &format!("unsigned char *{} = (unsigned char *)({});", t, ev.code)));
                    p1 = t;
                }
                let out = self.tmp_name("iost");
                pre.push(Self::line(
                    depth,
                    &format!(
                        "int64_t {} = levy_io_read_file(ctx, {}, {}, __FILE__, __LINE__);",
                        out, p0, p1
                    ),
                ));
                out
            }
            BuiltinKind::IoWriteFile | BuiltinKind::IoAppendFile => {
                let mut p0 = String::new();
                if let Some(a) = args.first() {
                    let ev = self.emit_expr(a, depth);
                    pre.extend(ev.pre);
                    let t = self.tmp_name("path");
                    pre.push(Self::line(depth, &format!("levy_slice {} = ({});", t, ev.code)));
                    p0 = t;
                }
                let mut p1 = String::new();
                if let Some(a) = args.get(1) {
                    let ev = self.emit_expr(a, depth);
                    pre.extend(ev.pre);
                    let t = self.tmp_name("data");
                    pre.push(Self::line(depth, &format!("levy_slice {} = ({});", t, ev.code)));
                    p1 = t;
                }
                let out = self.tmp_name("iost");
                let fname = if kind == BuiltinKind::IoWriteFile {
                    "levy_io_write_file"
                } else {
                    "levy_io_append_file"
                };
                pre.push(Self::line(
                    depth,
                    &format!(
                        "int64_t {} = {}(ctx, {}, {}, __FILE__, __LINE__);",
                        out, fname, p0, p1
                    ),
                ));
                out
            }
            BuiltinKind::IoReadLine => {
                let mut p0 = String::new();
                if let Some(a) = args.first() {
                    let ev = self.emit_expr(a, depth);
                    pre.extend(ev.pre);
                    let t = self.tmp_name("outhdr");
                    pre.push(Self::line(depth, &format!("unsigned char *{} = (unsigned char *)({});", t, ev.code)));
                    p0 = t;
                }
                let out = self.tmp_name("iost");
                pre.push(Self::line(
                    depth,
                    &format!(
                        "int64_t {} = levy_io_read_line(ctx, {}, __FILE__, __LINE__);",
                        out, p0
                    ),
                ));
                out
            }
            BuiltinKind::StrParseF64 => {
                let mut p0 = String::new();
                if let Some(a) = args.first() {
                    let ev = self.emit_expr(a, depth);
                    pre.extend(ev.pre);
                    let t = self.tmp_name("ps");
                    pre.push(Self::line(depth, &format!("levy_slice {} = ({});", t, ev.code)));
                    p0 = t;
                }
                let mut p1 = String::new();
                if let Some(a) = args.get(1) {
                    let ev = self.emit_expr(a, depth);
                    pre.extend(ev.pre);
                    let t = self.tmp_name("pfout");
                    pre.push(Self::line(depth, &format!("double *{} = (double *)({});", t, ev.code)));
                    p1 = t;
                }
                let out = self.tmp_name("pfst");
                pre.push(Self::line(
                    depth,
                    &format!(
                        "int64_t {} = levy_str_parse_f64({}, {}, __FILE__, __LINE__);",
                        out, p0, p1
                    ),
                ));
                out
            }
            BuiltinKind::ThreadHardwareThreads => {
                let out = self.tmp_name("nthreads");
                pre.push(Self::line(
                    depth,
                    &format!("int64_t {} = levy_hardware_threads();", out),
                ));
                out
            }
            BuiltinKind::ThreadSleepMs => {
                if let Some(a) = args.first() {
                    let ev = self.emit_expr(a, depth);
                    pre.extend(ev.pre);
                    pre.push(Self::line(
                        depth,
                        &format!("levy_sleep_ms((int64_t)({}));", ev.code),
                    ));
                }
                String::new()
            }
            BuiltinKind::Abort => {
                if let Some(a) = args.first() {
                    let av = self.emit_expr(a, depth);
                    pre.extend(av.pre);
                    if av.ty == IrType::SliceU8 {
                        pre.push(Self::line(
                            depth,
                            &format!("levy_runtime_abort({}, __FILE__, __LINE__);", av.code),
                        ));
                    } else {
                        if av.ty != IrType::Unit && !av.code.is_empty() {
                            let tmp = self.tmp_name("ab");
                            pre.push(Self::line(
                                depth,
                                &format!("{} {} = ({}); (void){};", self.c_type(av.ty), tmp, av.code, tmp),
                            ));
                        }
                        pre.push(Self::line(depth, "levy_plain_abort(__FILE__, __LINE__);"));
                    }
                } else {
                    pre.push(Self::line(depth, "levy_plain_abort(__FILE__, __LINE__);"));
                }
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
                if wrap || self.in_refinement {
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
                if self.in_refinement && ty.is_signed() {
                    format!(
                        "levy_wrap_{}_{}({}, {}, __FILE__, __LINE__)",
                        base,
                        type_suffix(ty),
                        a,
                        b
                    )
                } else {
                    format!(
                        "levy_{}_{}({}, {}, __FILE__, __LINE__)",
                        base,
                        type_suffix(ty),
                        a,
                        b
                    )
                }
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
