//! Semantic data structures: definitions, locals, types, resolutions.

use levy_ast::{BindingKind, NodeId, Purity};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeqKindTy {
    Frozen,
    Grow,
    GrowShrink,
    Bounded(Option<u64>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
    Array { elem: Box<Ty>, len: u64 },
    ArraySeq { elem: Box<Ty>, kind: SeqKindTy },
    Optional(Box<Ty>),
    ErrorUnion(Box<Ty>, Box<Ty>),
    Tuple(Vec<Ty>),
    Struct(DefId),
    Enum { def: DefId, var_mode: bool },
    Refined(Box<Ty>),
    Handle(Box<Ty>),
    Pool(Box<Ty>),
    Queue(Box<Ty>),
    Fn { params: Vec<Ty>, ret: Box<Ty> },
    /// Internal: untyped integer literal, replaced by a concrete type before
    /// it is stored in `node_types`.
    IntLit,
}

impl Ty {
    pub fn unref(&self) -> &Ty {
        match self {
            Ty::Ref { inner, .. } => inner.unref(),
            Ty::Refined(base) => base.unref(),
            other => other,
        }
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }

    pub fn is_int(&self) -> bool {
        matches!(self, Ty::Int(_) | Ty::IntLit)
    }

    pub fn is_numeric(&self) -> bool {
        matches!(self, Ty::Int(_) | Ty::IntLit | Ty::Float(_))
    }

    pub fn as_int(&self) -> Option<IntTy> {
        match self {
            Ty::Int(i) => Some(*i),
            Ty::Refined(base) => base.as_int(),
            _ => None,
        }
    }

    /// Struct/array field access and method auto-deref helper.
    pub fn deref_for_access(&self) -> &Ty {
        match self {
            Ty::Ref { inner, .. } => inner.deref_for_access(),
            Ty::Refined(base) => base.deref_for_access(),
            other => other,
        }
    }

    pub fn strip_refined(&self) -> &Ty {
        match self {
            Ty::Refined(base) => base.strip_refined(),
            other => other,
        }
    }

    /// Whether this type is fixed-size (safe to copy implicitly, R7 bounded
    /// arrays are fixed even though their length varies at runtime).
    pub fn is_fixed(&self) -> bool {
        match self.strip_refined() {
            Ty::Error | Ty::Never | Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::Float(_)
            | Ty::CPtr | Ty::Ref { .. } | Ty::Slice { .. } | Ty::Refined(_)
            | Ty::Handle(_) => true,
            Ty::Array { elem, .. } => elem.is_fixed(),
            Ty::ArraySeq { elem, kind } => {
                matches!(kind, SeqKindTy::Bounded(Some(_))) && elem.is_fixed()
            }
            Ty::Optional(inner) => inner.is_fixed(),
            Ty::ErrorUnion(ok, err) => ok.is_fixed() && err.is_fixed(),
            Ty::Tuple(elems) => elems.iter().all(Ty::is_fixed),
            Ty::Struct(_) => false, // refined below when definitions are available
            Ty::Enum { .. } => false,
            Ty::Pool(_) | Ty::Queue(_) | Ty::Fn { .. } => false,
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
            Ty::Struct(_) | Ty::Enum { .. } => true,
            Ty::Pool(_) | Ty::Queue(_) => true,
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

#[derive(Clone, Debug)]
pub struct FnInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub ret: Ty,
    pub is_recursive: bool,
    pub body: Option<NodeId>,
    pub purity: Purity,
    pub span: Span,
    pub signature_span: Span,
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
    Abort,
    Exit,
    Some,
    Ok,
    Err,
}

impl BuiltinKind {
    pub fn name(self) -> &'static str {
        match self {
            BuiltinKind::Print => "io::print",
            BuiltinKind::Println => "io::println",
            BuiltinKind::Eprintln => "io::eprintln",
            BuiltinKind::Str => "str",
            BuiltinKind::Abort => "abort",
            BuiltinKind::Exit => "exit",
            BuiltinKind::Some => "Some",
            BuiltinKind::Ok => "Ok",
            BuiltinKind::Err => "Err",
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
}

#[derive(Clone, Debug)]
pub struct CheckedModule {
    pub source: SourceId,
    pub display_name: String,
    pub module_path: Vec<String>,
    pub is_builtin_std: bool,
    pub node_types: Vec<Ty>,
    pub resolutions: Vec<Resolution>,
}

pub struct CheckedProgram {
    pub loaded: crate::loader::LoadedProgram,
    pub modules: Vec<CheckedModule>,
    pub defs: Vec<Def>,
    pub locals: Vec<LocalInfo>,
    pub diagnostics: Vec<levy_diag::Diagnostic>,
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
        Ty::Struct(id) => match defs.get(id.0 as usize).map(|d| &d.kind) {
            Some(DefKind::Struct(s)) => s.name.clone(),
            _ => "<struct>".to_string(),
        },
        Ty::Enum { def, var_mode } => {
            let name = match defs.get(def.0 as usize).map(|d| &d.kind) {
                Some(DefKind::Enum(e)) => e.name.clone(),
                _ => "<enum>".to_string(),
            };
            if *var_mode {
                format!("{}..", name)
            } else {
                name
            }
        }
        Ty::Refined(base) => ty_to_string(base, defs),
        Ty::Handle(inner) => format!("{}@", ty_to_string(inner, defs)),
        Ty::Pool(inner) => format!("Pool[{}]", ty_to_string(inner, defs)),
        Ty::Queue(inner) => format!("Queue[{}]", ty_to_string(inner, defs)),
        Ty::Fn { params, ret } => format!(
            "fn({}) -> {}",
            params.iter().map(|t| ty_to_string(t, defs)).collect::<Vec<_>>().join(", "),
            ty_to_string(ret, defs)
        ),
        Ty::IntLit => "{integer}".to_string(),
    }
}
