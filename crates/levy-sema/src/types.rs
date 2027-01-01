//! Semantic data structures: definitions, locals, types, resolutions.

use levy_ast::{BinOp, BindingKind, NodeId, Purity, UnaryOp};
use levy_diag::{SourceId, Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DefId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntTy {
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
}

impl IntTy {
    pub fn name(self) -> &'static str {
        match self {
            IntTy::I8 => "i8",
            IntTy::I16 => "i16",
            IntTy::I32 => "i32",
            IntTy::I64 => "i64",
            IntTy::Isize => "isize",
            IntTy::U8 => "u8",
            IntTy::U16 => "u16",
            IntTy::U32 => "u32",
            IntTy::U64 => "u64",
            IntTy::Usize => "usize",
        }
    }

    pub fn is_signed(self) -> bool {
        matches!(self, IntTy::I8 | IntTy::I16 | IntTy::I32 | IntTy::I64 | IntTy::Isize)
    }

    pub fn bits(self) -> u32 {
        match self {
            IntTy::I8 | IntTy::U8 => 8,
            IntTy::I16 | IntTy::U16 => 16,
            IntTy::I32 | IntTy::U32 => 32,
            IntTy::I64 | IntTy::U64 => 64,
            IntTy::Isize | IntTy::Usize => (core::mem::size_of::<usize>() * 8) as u32,
        }
    }

    pub fn min(self) -> i128 {
        if self.is_signed() {
            -(1i128 << (self.bits() - 1))
        } else {
            0
        }
    }

    pub fn max(self) -> i128 {
        if self.is_signed() {
            (1i128 << (self.bits() - 1)) - 1
        } else if self.bits() == 64 {
            u64::MAX as i128
        } else {
            (1i128 << self.bits()) - 1
        }
    }

    pub fn fits(self, v: i128) -> bool {
        v >= self.min() && v <= self.max()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FloatTy {
    F32,
    F64,
}

impl FloatTy {
    pub fn name(self) -> &'static str {
        match self {
            FloatTy::F32 => "f32",
            FloatTy::F64 => "f64",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ConstVal {
    /// A concrete integer value. `i128` represents every exact-width Levy
    /// integer including `u64::MAX`/`usize::MAX`.
    Lit(i128),
    Param { owner: DefId, index: u32, name: String, ty: IntTy },
    Unary { op: UnaryOp, ty: IntTy, expr: Box<ConstVal> },
    Binary { op: BinOp, ty: IntTy, lhs: Box<ConstVal>, rhs: Box<ConstVal> },
    MinMax { is_max: bool, ty: IntTy, lhs: Box<ConstVal>, rhs: Box<ConstVal> },
}

impl ConstVal {
    pub fn lit(v: i128) -> Self { ConstVal::Lit(v) }
    pub fn param(owner: DefId, index: u32, name: impl Into<String>) -> Self {
        Self::param_typed(owner, index, name, IntTy::Usize)
    }
    pub fn param_typed(owner: DefId, index: u32, name: impl Into<String>, ty: IntTy) -> Self {
        ConstVal::Param { owner, index, name: name.into(), ty }
    }
    pub fn unary(op: UnaryOp, ty: IntTy, expr: ConstVal) -> Self {
        let raw = ConstVal::Unary { op, ty, expr: Box::new(expr) };
        raw.eval().map(Self::Lit).unwrap_or(raw)
    }
    pub fn binary(op: BinOp, ty: IntTy, lhs: ConstVal, rhs: ConstVal) -> Self {
        let raw = ConstVal::Binary {
            op,
            ty,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        };
        raw.eval().map(Self::Lit).unwrap_or(raw)
    }
    pub fn as_i64(&self) -> Option<i64> {
        self.eval().and_then(|v| i64::try_from(v).ok())
    }
    pub fn as_i128(&self) -> Option<i128> { self.eval() }
    /// Evaluate this type-level constant with v1 exact-width two's-complement
    /// arithmetic (see `fragment.rs`). Returns `None` if it still contains a
    /// symbolic `const` generic parameter or is not an integer expression.
    pub fn eval(&self) -> Option<i128> {
        use crate::fragment::{eval_binary, eval_unary, FragInt, FragValue};
        let to_frag = |ty: IntTy, v: i128| FragValue::Int(FragInt::from_i128(ty, v));
        let from_frag = |v: FragValue| match v {
            FragValue::Int(i) => Some(i.to_i128()),
            FragValue::Bool(_) => None,
        };
        match self {
            ConstVal::Lit(v) => Some(*v),
            ConstVal::Param { .. } => None,
            ConstVal::Unary { op, ty, expr } => {
                let v = expr.eval()?;
                let r = eval_unary(*op, to_frag(*ty, v)).ok()?;
                from_frag(r)
            }
            ConstVal::Binary { op, ty, lhs, rhs } => {
                let a = lhs.eval()?;
                let b = rhs.eval()?;
                let r = eval_binary(*op, to_frag(*ty, a), to_frag(*ty, b)).ok()?;
                from_frag(r)
            }
            ConstVal::MinMax { is_max, ty, lhs, rhs } => {
                let a = lhs.eval()?;
                let b = rhs.eval()?;
                let fa = FragInt::from_i128(*ty, a);
                let fb = FragInt::from_i128(*ty, b);
                let pick_a = if ty.is_signed() {
                    if *is_max { fa.to_i128() >= fb.to_i128() } else { fa.to_i128() <= fb.to_i128() }
                } else {
                    if *is_max { fa.raw() >= fb.raw() } else { fa.raw() <= fb.raw() }
                };
                Some(if pick_a { a } else { b })
            }
        }
    }
    pub fn is_symbolic(&self) -> bool { self.eval().is_none() }
    pub fn has_param(&self) -> bool {
        match self {
            ConstVal::Param { .. } => true,
            ConstVal::Lit(_) => false,
            ConstVal::Unary { expr, .. } => expr.has_param(),
            ConstVal::Binary { lhs, rhs, .. } => lhs.has_param() || rhs.has_param(),
            ConstVal::MinMax { lhs, rhs, .. } => lhs.has_param() || rhs.has_param(),
        }
    }
    pub fn subst(&self, owner: DefId, args: &[GenericArg]) -> ConstVal {
        match self {
            ConstVal::Lit(v) => ConstVal::Lit(*v),
            ConstVal::Param { owner: o, index, .. } => {
                if *o == owner {
                    if let Some(GenericArg::Const(v)) = args.get(*index as usize) {
                        return v.eval().map(ConstVal::Lit).unwrap_or_else(|| v.clone());
                    }
                }
                self.clone()
            }
            ConstVal::Unary { op, ty, expr } => {
                let e = expr.subst(owner, args);
                ConstVal::Unary { op: *op, ty: *ty, expr: Box::new(e) }
                    .eval()
                    .map(ConstVal::Lit)
                    .unwrap_or_else(|| ConstVal::Unary {
                        op: *op,
                        ty: *ty,
                        expr: Box::new(expr.subst(owner, args)),
                    })
            }
            ConstVal::Binary { op, ty, lhs, rhs } => {
                let l = lhs.subst(owner, args);
                let r = rhs.subst(owner, args);
                ConstVal::Binary {
                    op: *op,
                    ty: *ty,
                    lhs: Box::new(l.clone()),
                    rhs: Box::new(r.clone()),
                }
                .eval()
                .map(ConstVal::Lit)
                .unwrap_or(ConstVal::Binary {
                    op: *op,
                    ty: *ty,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                })
            }
            ConstVal::MinMax { is_max, ty, lhs, rhs } => {
                let l = lhs.subst(owner, args);
                let r = rhs.subst(owner, args);
                ConstVal::MinMax {
                    is_max: *is_max,
                    ty: *ty,
                    lhs: Box::new(l.clone()),
                    rhs: Box::new(r.clone()),
                }
                .eval()
                .map(ConstVal::Lit)
                .unwrap_or(ConstVal::MinMax {
                    is_max: *is_max,
                    ty: *ty,
                    lhs: Box::new(l),
                    rhs: Box::new(r),
                })
            }
        }
    }
}

impl std::fmt::Display for ConstVal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConstVal::Lit(v) => write!(f, "{}", v),
            ConstVal::Param { name, .. } => write!(f, "{}", name),
            ConstVal::Unary { op, expr, .. } => write!(f, "({:?} {})", op, expr),
            ConstVal::Binary { op, lhs, rhs, .. } => write!(f, "({} {} {})", lhs, op.symbol(), rhs),
            ConstVal::MinMax { is_max, lhs, rhs, .. } => {
                write!(f, "{}({}, {})", if *is_max { "max" } else { "min" }, lhs, rhs)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GenericParamInfo {
    pub name: String,
    pub kind: GenericParamKindInfo,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GenericParamKindInfo {
    Type { bound: Option<Ty> },
    Const { ty: Ty },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GenericArg {
    Type(Ty),
    Const(ConstVal),
}

impl GenericArg {
    pub fn display(&self, defs: &[Def]) -> String {
        match self {
            GenericArg::Type(t) => ty_to_string(t, defs),
            GenericArg::Const(c) => format!("const {}", c),
        }
    }
    pub fn same(&self, other: &GenericArg) -> bool {
        match (self, other) {
            (GenericArg::Type(a), GenericArg::Type(b)) => a.strip_refined() == b.strip_refined(),
            (GenericArg::Const(a), GenericArg::Const(b)) => {
                match (a.eval(), b.eval()) {
                    (Some(x), Some(y)) => x == y,
                    _ => a == b,
                }
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SeqKindTy {
    Frozen,
    Grow,
    GrowShrink,
    Bounded(Option<ConstVal>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Error,
    Never,
    Unit,
    Bool,
    Int(IntTy),
    Float(FloatTy),
    CPtr,
    Ref { is_const: bool, inner: Box<Ty> },
    Slice { is_const: bool, inner: Box<Ty> },
    Array { elem: Box<Ty>, len: ConstVal },
    ArraySeq { elem: Box<Ty>, kind: SeqKindTy },
    Optional(Box<Ty>),
    ErrorUnion(Box<Ty>, Box<Ty>),
    Tuple(Vec<Ty>),
    Struct { def: DefId, args: Vec<GenericArg> },
    Enum { def: DefId, var_mode: bool, args: Vec<GenericArg> },
    /// A type generic parameter inside its declaring template. Substituted
    /// away at monomorphization.
    TypeParam { owner: DefId, index: u32, name: String },
    Refined(Box<Ty>, u32),
    Handle(Box<Ty>),
    Pool(Box<Ty>),
    Queue(Box<Ty>),
    Sender(Box<Ty>),
    Receiver(Box<Ty>),
    Thread,
    Fn { params: Vec<Ty>, ret: Box<Ty> },
    /// Internal: untyped integer literal, replaced by a concrete type before
    /// it is stored in `node_types`.
    IntLit,
}

impl Ty {
    pub fn unref(&self) -> &Ty {
        match self {
            Ty::Ref { inner, .. } => inner.unref(),
            Ty::Refined(base, _) => base.unref(),
            other => other,
        }
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }

    pub fn is_int(&self) -> bool {
        match self {
            Ty::Refined(base, _) => base.is_int(),
            Ty::Int(_) | Ty::IntLit => true,
            _ => false,
        }
    }

    pub fn is_numeric(&self) -> bool {
        match self {
            Ty::Refined(base, _) => base.is_numeric(),
            Ty::Int(_) | Ty::IntLit | Ty::Float(_) => true,
            _ => false,
        }
    }

    pub fn as_int(&self) -> Option<IntTy> {
        match self {
            Ty::Int(i) => Some(*i),
            Ty::Refined(base, _) => base.as_int(),
            _ => None,
        }
    }

    /// Struct/array field access and method auto-deref helper.
    pub fn deref_for_access(&self) -> &Ty {
        match self {
            Ty::Ref { inner, .. } => inner.deref_for_access(),
            Ty::Refined(base, _) => base.deref_for_access(),
            other => other,
        }
    }

    pub fn strip_refined(&self) -> &Ty {
        match self {
            Ty::Refined(base, _) => base.strip_refined(),
            other => other,
        }
    }

    /// Whether this type is fixed-size (safe to copy implicitly, R7 bounded
    /// arrays are fixed even though their length varies at runtime).
    pub fn is_fixed(&self) -> bool {
        match self.strip_refined() {
            Ty::Error | Ty::Never | Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::Float(_)
            | Ty::CPtr | Ty::Ref { .. } | Ty::Slice { .. } | Ty::Refined(_, _)
            | Ty::Handle(_) | Ty::Queue(_) | Ty::Sender(_) | Ty::Receiver(_) | Ty::Thread => true,
            Ty::Array { elem, .. } => elem.is_fixed(),
            Ty::ArraySeq { elem, kind } => {
                matches!(kind, SeqKindTy::Bounded(Some(_))) && elem.is_fixed()
            }
            Ty::Optional(inner) => inner.is_fixed(),
            Ty::ErrorUnion(ok, err) => ok.is_fixed() && err.is_fixed(),
            Ty::Tuple(elems) => elems.iter().all(Ty::is_fixed),
            Ty::Struct { .. } => false, // refined below when definitions are available
            Ty::Enum { .. } => false,
            Ty::TypeParam { .. } => true,
            Ty::Pool(_) | Ty::Fn { .. } => false,
            Ty::IntLit => true,
        }
    }

    /// Non-fixed values require an explicit `copy(x)` before implicit copy.
    pub fn requires_explicit_copy(&self) -> bool {
        match self.strip_refined() {
            Ty::ArraySeq { elem, kind } => {
                !matches!(kind, SeqKindTy::Bounded(Some(_))) || elem.requires_explicit_copy()
            }
            Ty::Array { elem, .. } => elem.requires_explicit_copy(),
            Ty::Tuple(elems) => elems.iter().any(Ty::requires_explicit_copy),
            Ty::Optional(inner) => inner.requires_explicit_copy(),
            Ty::ErrorUnion(a, b) => a.requires_explicit_copy() || b.requires_explicit_copy(),
            Ty::Struct { .. } | Ty::Enum { .. } => true,
            Ty::Pool(_) | Ty::Sender(_) | Ty::Receiver(_) | Ty::TypeParam { .. } => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub name: String,
    pub ty: Ty,
    pub is_pub: bool,
    pub default: Option<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct StructInfo {
    pub name: String,
    pub is_extern: bool,
    pub fields: Vec<FieldInfo>,
    pub span: Span,
    pub node: NodeId,
}

#[derive(Clone, Debug)]
pub enum VariantKindInfo {
    Unit,
    Tuple(Vec<Ty>),
    Struct(Vec<FieldInfo>),
}

#[derive(Clone, Debug)]
pub struct VariantInfo {
    pub name: String,
    pub kind: VariantKindInfo,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct EnumInfo {
    pub name: String,
    pub variants: Vec<VariantInfo>,
    pub span: Span,
    pub node: NodeId,
}

#[derive(Clone, Debug)]
pub struct ParamInfo {
    pub name: String,
    pub ty: Ty,
    pub is_var: bool,
    pub default: Option<NodeId>,
    pub span: Span,
    pub local: LocalId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FnLinkage {
    Normal,
    /// Declared with `extern fn` / `extern "lib" fn` / inside `extern "lib" { ... }`.
    Extern {
        library: Option<String>,
        symbol: Option<String>,
    },
    /// Declared with `export fn` / `export "c_sym" fn`.
    Export { symbol: Option<String> },
}

impl FnLinkage {
    pub fn is_extern(&self) -> bool {
        matches!(self, FnLinkage::Extern { .. })
    }

    pub fn is_export(&self) -> bool {
        matches!(self, FnLinkage::Export { .. })
    }

    pub fn is_ffi(&self) -> bool {
        !matches!(self, FnLinkage::Normal)
    }

    pub fn symbol<'a>(&'a self, fallback: &'a str) -> &'a str {
        match self {
            FnLinkage::Normal => fallback,
            FnLinkage::Extern { symbol: Some(s), .. } => s,
            FnLinkage::Extern { symbol: None, .. } => fallback,
            FnLinkage::Export { symbol: Some(s) } => s,
            FnLinkage::Export { symbol: None } => fallback,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FnInfo {
    pub name: String,
    /// Original source-level function name for diagnostics/contract tables
    /// when `name` is a monomorphized or synthetic symbol.
    pub contract_name: Option<String>,
    pub is_thread: bool,
    pub params: Vec<ParamInfo>,
    pub ret: Ty,
    pub is_recursive: bool,
    pub body: Option<NodeId>,
    pub purity: Purity,
    pub span: Span,
    pub signature_span: Span,
    pub linkage: FnLinkage,
}

#[derive(Clone, Debug)]
pub struct GlobalInfo {
    pub name: String,
    pub ty: Option<Ty>,
    pub init: Option<NodeId>,
    pub kind: BindingKind,
    pub is_pub: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum DefKind {
    Pending,
    Fn(FnInfo),
    Struct(StructInfo),
    Enum(EnumInfo),
    Alias(Ty),
    Global(GlobalInfo),
}

#[derive(Clone, Debug)]
pub struct Def {
    pub module: usize,
    pub node: NodeId,
    pub name: String,
    pub is_pub: bool,
    pub span: Span,
    pub kind: DefKind,
    pub generics: Vec<GenericParamInfo>,
}

#[derive(Clone, Debug)]
pub struct LocalInfo {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    pub is_const: bool,
    pub decl_span: Span,
    pub module: usize,
    pub fn_node: Option<NodeId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinKind {
    Print,
    Println,
    Eprintln,
    Str,
    Format,
    Abort,
    Exit,
    Some,
    Ok,
    Err,
    IoReadFile,
    IoWriteFile,
    IoAppendFile,
    IoReadLine,
    StrParseF64,
    ThreadHardwareThreads,
    ThreadSleepMs,
}

impl BuiltinKind {
    pub fn name(self) -> &'static str {
        match self {
            BuiltinKind::Print => "io::print",
            BuiltinKind::Println => "io::println",
            BuiltinKind::Eprintln => "io::eprintln",
            BuiltinKind::Str => "str",
            BuiltinKind::Format => "format",
            BuiltinKind::Abort => "abort",
            BuiltinKind::Exit => "exit",
            BuiltinKind::Some => "Some",
            BuiltinKind::Ok => "Ok",
            BuiltinKind::Err => "Err",
            BuiltinKind::IoReadFile => "__levy_io_read_file",
            BuiltinKind::IoWriteFile => "__levy_io_write_file",
            BuiltinKind::IoAppendFile => "__levy_io_append_file",
            BuiltinKind::IoReadLine => "__levy_io_read_line",
            BuiltinKind::StrParseF64 => "__levy_str_parse_f64",
            BuiltinKind::ThreadHardwareThreads => "__levy_thread_hardware_threads",
            BuiltinKind::ThreadSleepMs => "__levy_thread_sleep_ms",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    None,
    Local(LocalId),
    Def(DefId),
    Builtin(BuiltinKind),
    EnumVariant { def: DefId, variant: u32 },
    Module(usize),
    ResultValue,
    ErrValue,
    Old,
    ContractRefDeref(LocalId),
}

#[derive(Clone, Debug)]
pub(crate) enum GenericBinding {
    Type { owner: DefId, index: u32, name: String },
    Const { owner: DefId, index: u32, name: String, ty: IntTy },
    ConcreteType(Ty),
    ConcreteConst(ConstVal, IntTy),
}

#[derive(Clone, Debug)]
pub struct RefinementInfo {
    pub base: Ty,
    pub pred: NodeId,
    pub module: usize,
    pub bound_local: LocalId,
    pub var_name: String,
    pub var_span: Span,
    pub span: Span,
    pub pred_span: Span,
    /// Value-parameter locals visible at the type's declaration point.
    pub extra_locals: Vec<(String, LocalId)>,
    /// Generic bindings visible at the type's declaration point (const
    /// generic parameters used by the predicate, or concrete values after
    /// monomorphization).
    pub(crate) generic_scope: Vec<(String, GenericBinding)>,
}

#[derive(Clone, Debug)]
pub struct MonoCallInfo {
    pub def: DefId,
    pub drop_args: Vec<u32>,
    pub capture_locals: Vec<LocalId>,
    /// Capture parameters forwarded directly (already reference-typed locals)
    /// from a specialized higher-order function into a closure helper.
    pub forward_capture_locals: Vec<LocalId>,
}

#[derive(Clone, Debug)]
pub struct CheckedModule {
    pub source: SourceId,
    pub display_name: String,
    pub module_path: Vec<String>,
    pub is_builtin_std: bool,
    pub node_types: Vec<Ty>,
    pub resolutions: Vec<Resolution>,
    pub node_generic_args: Vec<Option<Vec<GenericArg>>>,
    pub node_consts: Vec<Option<ConstVal>>,
    pub node_mono_info: Vec<Option<MonoCallInfo>>,
    pub source_text: String,
}

pub struct CheckedProgram {
    pub loaded: crate::loader::LoadedProgram,
    pub modules: Vec<CheckedModule>,
    pub defs: Vec<Def>,
    pub locals: Vec<LocalInfo>,
    pub diagnostics: Vec<levy_diag::Diagnostic>,
    /// Number of definitions that came from source (before synthetic
    /// generic/closure specializations were appended).
    pub source_def_count: usize,
    pub refinements: Vec<RefinementInfo>,
    /// Mutable globals transitively referenced by each `thread fn` (keyed by
    /// function DefId). Used by IR/codegen to snapshot each worker's copy.
    pub thread_globals: std::collections::HashMap<u32, Vec<u32>>,
    pub fragment_results: Vec<FragmentResult>,
    /// Specialized generic struct field types (with concrete refinement
    /// descriptor ids) keyed by `(def, generic args)`.
    pub struct_instantiations: std::collections::HashMap<String, Vec<FieldInfo>>,
    /// Specialized generic enum variant types keyed by `(def, generic args)`.
    pub enum_instantiations: std::collections::HashMap<String, Vec<VariantInfo>>,
}

/// Deterministic record of a compile-time type-level fragment evaluation.
#[derive(Clone, Debug)]
pub struct FragmentResult {
    pub module: usize,
    pub kind: &'static str,
    pub span: Span,
    pub value: String,
}

impl crate::loader::LoadedProgram {
    /// Preserve declaration order within each module and initialize imported
    /// globals first. Keep definition IDs stable for diagnostics and lowering.
    pub fn global_indices(&self, defs: &[Def]) -> Vec<usize> {
        let mut by_module = vec![Vec::new(); self.modules.len()];
        for (i, def) in defs.iter().enumerate() {
            if matches!(def.kind, DefKind::Global(_)) {
                by_module[def.module].push(i);
            }
        }
        self.import_order.iter().flat_map(|&m| by_module[m].iter().copied()).collect()
    }
}

impl CheckedProgram {
    pub fn def(&self, id: DefId) -> &Def {
        &self.defs[id.0 as usize]
    }

    pub fn local(&self, id: LocalId) -> &LocalInfo {
        &self.locals[id.0 as usize]
    }

    pub fn node_ty(&self, module: usize, node: NodeId) -> &Ty {
        &self.modules[module].node_types[node.0 as usize]
    }

    pub fn resolution(&self, module: usize, node: NodeId) -> Resolution {
        self.modules[module].resolutions[node.0 as usize]
    }

    pub fn mono_info(&self, module: usize, node: NodeId) -> Option<&MonoCallInfo> {
        self.modules.get(module)?.node_mono_info.get(node.0 as usize)?.as_ref()
    }

    pub fn node_const(&self, module: usize, node: NodeId) -> Option<&ConstVal> {
        self.modules.get(module)?.node_consts.get(node.0 as usize)?.as_ref()
    }

    pub fn struct_fields(&self, def: DefId, args: &[GenericArg]) -> Vec<FieldInfo> {
        let key = agg_inst_key(def, args);
        if let Some(fs) = self.struct_instantiations.get(&key) {
            return fs.clone();
        }
        match self.defs.get(def.0 as usize).map(|d| &d.kind) {
            Some(DefKind::Struct(info)) => fields_with_args(&info.fields, def, args),
            _ => Vec::new(),
        }
    }

    pub fn enum_variants(&self, def: DefId, args: &[GenericArg]) -> Vec<VariantInfo> {
        let key = agg_inst_key(def, args);
        if let Some(vs) = self.enum_instantiations.get(&key) {
            return vs.clone();
        }
        match self.defs.get(def.0 as usize).map(|d| &d.kind) {
            Some(DefKind::Enum(info)) => variants_with_args(&info.variants, def, args),
            _ => Vec::new(),
        }
    }

    pub fn generic_args(&self, module: usize, node: NodeId) -> Option<&[GenericArg]> {
        self.modules.get(module)?.node_generic_args.get(node.0 as usize)?.as_deref()
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == levy_diag::Severity::Error)
    }

    pub fn ty_string(&self, ty: &Ty) -> String {
        ty_to_string(ty, &self.defs)
    }
}

pub fn ty_to_string(ty: &Ty, defs: &[Def]) -> String {
    match ty {
        Ty::Error => "<error>".to_string(),
        Ty::Never => "never".to_string(),
        Ty::Unit => "()".to_string(),
        Ty::Bool => "bool".to_string(),
        Ty::Int(i) => i.name().to_string(),
        Ty::Float(f) => f.name().to_string(),
        Ty::CPtr => "c_ptr".to_string(),
        Ty::Ref { is_const, inner } => format!(
            "&{}{}",
            if *is_const { "const " } else { "" },
            ty_to_string(inner, defs)
        ),
        Ty::Slice { is_const, inner } => format!(
            "[:]{}",
            if *is_const { "const " } else { "" },
        ) + &ty_to_string(inner, defs),
        Ty::Array { elem, len } => format!("[{}; {}]", ty_to_string(elem, defs), len),
        Ty::ArraySeq { elem, kind } => {
            let prefix = match kind {
                SeqKindTy::Frozen => "[]",
                SeqKindTy::Grow => "[+]",
                SeqKindTy::GrowShrink => "[+-]",
                SeqKindTy::Bounded(None) => "[..]",
                SeqKindTy::Bounded(Some(_)) => "[..N]",
            };
            format!("{}{}", prefix, ty_to_string(elem, defs))
        }
        Ty::Optional(inner) => format!("{}?", ty_to_string(inner, defs)),
        Ty::ErrorUnion(ok, err) => format!(
            "{} ! {}",
            ty_to_string(ok, defs),
            ty_to_string(err, defs)
        ),
        Ty::Tuple(elems) => {
            if elems.is_empty() {
                "()".to_string()
            } else if elems.len() == 1 {
                format!("({},)", ty_to_string(&elems[0], defs))
            } else {
                format!(
                    "({})",
                    elems.iter().map(|t| ty_to_string(t, defs)).collect::<Vec<_>>().join(", ")
                )
            }
        }
        Ty::Struct { def: id, args } => {
            let name = match defs.get(id.0 as usize).map(|d| &d.kind) {
                Some(DefKind::Struct(s)) => s.name.clone(),
                _ => "<struct>".to_string(),
            };
            if args.is_empty() {
                name
            } else {
                format!(
                    "{}[{}]",
                    name,
                    args.iter().map(|a| a.display(defs)).collect::<Vec<_>>().join(", ")
                )
            }
        }
        Ty::Enum { def, var_mode, args } => {
            let name = match defs.get(def.0 as usize).map(|d| &d.kind) {
                Some(DefKind::Enum(e)) => e.name.clone(),
                _ => "<enum>".to_string(),
            };
            let base = if args.is_empty() {
                name
            } else {
                format!(
                    "{}[{}]",
                    name,
                    args.iter().map(|a| a.display(defs)).collect::<Vec<_>>().join(", ")
                )
            };
            if *var_mode {
                format!("{}..", base)
            } else {
                base
            }
        }
        Ty::TypeParam { name, .. } => name.clone(),
        Ty::Refined(base, _) => ty_to_string(base, defs),
        Ty::Handle(inner) => format!("{}@", ty_to_string(inner, defs)),
        Ty::Pool(inner) => format!("Pool[{}]", ty_to_string(inner, defs)),
        Ty::Queue(inner) => format!("Queue[{}]", ty_to_string(inner, defs)),
        Ty::Sender(inner) => format!("Sender[{}]", ty_to_string(inner, defs)),
        Ty::Receiver(inner) => format!("Receiver[{}]", ty_to_string(inner, defs)),
        Ty::Thread => "Thread".to_string(),
        Ty::Fn { params, ret } => format!(
            "fn({}) -> {}",
            params.iter().map(|t| ty_to_string(t, defs)).collect::<Vec<_>>().join(", "),
            ty_to_string(ret, defs)
        ),
        Ty::IntLit => "{integer}".to_string(),
    }
}


// ---------------------------------------------------------------------------
// Generic substitution helpers (M10)
// ---------------------------------------------------------------------------

pub fn subst_generic_arg(arg: &GenericArg, owner: DefId, args: &[GenericArg]) -> GenericArg {
    match arg {
        GenericArg::Type(t) => GenericArg::Type(subst_ty(t, owner, args)),
        GenericArg::Const(c) => GenericArg::Const(c.subst(owner, args)),
    }
}

pub fn subst_ty(ty: &Ty, owner: DefId, args: &[GenericArg]) -> Ty {
    match ty {
        Ty::TypeParam { owner: o, index, name: _ } => {
            if *o == owner {
                if let Some(GenericArg::Type(t)) = args.get(*index as usize) {
                    return t.clone();
                }
            }
            ty.clone()
        }
        Ty::Ref { is_const, inner } => Ty::Ref {
            is_const: *is_const,
            inner: Box::new(subst_ty(inner, owner, args)),
        },
        Ty::Slice { is_const, inner } => Ty::Slice {
            is_const: *is_const,
            inner: Box::new(subst_ty(inner, owner, args)),
        },
        Ty::Array { elem, len } => Ty::Array {
            elem: Box::new(subst_ty(elem, owner, args)),
            len: len.subst(owner, args),
        },
        Ty::ArraySeq { elem, kind } => Ty::ArraySeq {
            elem: Box::new(subst_ty(elem, owner, args)),
            kind: match kind {
                SeqKindTy::Bounded(Some(n)) => SeqKindTy::Bounded(Some(n.subst(owner, args))),
                other => other.clone(),
            },
        },
        Ty::Optional(inner) => Ty::Optional(Box::new(subst_ty(inner, owner, args))),
        Ty::ErrorUnion(ok, err) => Ty::ErrorUnion(
            Box::new(subst_ty(ok, owner, args)),
            Box::new(subst_ty(err, owner, args)),
        ),
        Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| subst_ty(t, owner, args)).collect()),
        Ty::Struct { def, args: gargs } => Ty::Struct {
            def: *def,
            args: gargs.iter().map(|a| subst_generic_arg(a, owner, args)).collect(),
        },
        Ty::Enum { def, var_mode, args: gargs } => Ty::Enum {
            def: *def,
            var_mode: *var_mode,
            args: gargs.iter().map(|a| subst_generic_arg(a, owner, args)).collect(),
        },
        Ty::Refined(inner, id) => Ty::Refined(Box::new(subst_ty(inner, owner, args)), *id),
        Ty::Handle(inner) => Ty::Handle(Box::new(subst_ty(inner, owner, args))),
        Ty::Pool(inner) => Ty::Pool(Box::new(subst_ty(inner, owner, args))),
        Ty::Queue(inner) => Ty::Queue(Box::new(subst_ty(inner, owner, args))),
        Ty::Sender(inner) => Ty::Sender(Box::new(subst_ty(inner, owner, args))),
        Ty::Receiver(inner) => Ty::Receiver(Box::new(subst_ty(inner, owner, args))),
        Ty::Thread => Ty::Thread,
        Ty::Fn { params, ret } => Ty::Fn {
            params: params.iter().map(|t| subst_ty(t, owner, args)).collect(),
            ret: Box::new(subst_ty(ret, owner, args)),
        },
        Ty::Error | Ty::Never | Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::Float(_)
        | Ty::CPtr | Ty::IntLit => ty.clone(),
    }
}

pub fn agg_inst_key(def: DefId, args: &[GenericArg]) -> String {
    format!("{}:{:?}", def.0, args)
}

pub fn fields_with_args(fields: &[FieldInfo], owner: DefId, args: &[GenericArg]) -> Vec<FieldInfo> {
    fields
        .iter()
        .map(|f| {
            let mut out = f.clone();
            out.ty = subst_ty(&f.ty, owner, args);
            out
        })
        .collect()
}

pub fn variants_with_args(variants: &[VariantInfo], owner: DefId, args: &[GenericArg]) -> Vec<VariantInfo> {
    variants
        .iter()
        .map(|v| VariantInfo {
            name: v.name.clone(),
            span: v.span,
            kind: match &v.kind {
                VariantKindInfo::Unit => VariantKindInfo::Unit,
                VariantKindInfo::Tuple(ts) => VariantKindInfo::Tuple(
                    ts.iter().map(|t| subst_ty(t, owner, args)).collect(),
                ),
                VariantKindInfo::Struct(fs) => {
                    VariantKindInfo::Struct(fields_with_args(fs, owner, args))
                }
            },
        })
        .collect()
}

pub fn generic_param_at(defs: &[Def], owner: DefId, index: u32) -> Option<&GenericParamInfo> {
    defs.get(owner.0 as usize)
        .and_then(|d| d.generics.get(index as usize))
}

/// If `ty` is a type generic parameter with a function bound, return that
/// bound signature (with sibling parameters left as TypeParam placeholders).
pub fn fn_bound_of_ty(defs: &[Def], ty: &Ty) -> Option<Ty> {
    match ty.strip_refined() {
        Ty::TypeParam { owner, index, .. } => {
            match &generic_param_at(defs, *owner, *index)?.kind {
                GenericParamKindInfo::Type { bound: Some(Ty::Fn { params, ret }) } => {
                    // Substitute all params of owner with their own TypeParam
                    // placeholders so references to T/U stay symbolic in body checking.
                    let args: Vec<GenericArg> = defs[owner.0 as usize]
                        .generics
                        .iter()
                        .enumerate()
                        .map(|(i, g)| match &g.kind {
                            GenericParamKindInfo::Type { .. } => GenericArg::Type(Ty::TypeParam {
                                owner: *owner,
                                index: i as u32,
                                name: g.name.clone(),
                            }),
                            GenericParamKindInfo::Const { ty } => GenericArg::Const(ConstVal::param_typed(
                                *owner,
                                i as u32,
                                g.name.clone(),
                                ty.strip_refined().as_int().unwrap_or(IntTy::Usize),
                            )),
                        })
                        .collect();
                    Some(Ty::Fn {
                        params: params.iter().map(|t| subst_ty(t, *owner, &args)).collect(),
                        ret: Box::new(subst_ty(ret, *owner, &args)),
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}
