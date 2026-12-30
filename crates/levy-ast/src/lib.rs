//! Index-based AST for Levy.
//!
//! Every syntax node lives in one arena (`Ast::nodes`) and is addressed by a
//! `NodeId(u32)`. Nodes carry spans; there are no lifetimes in AST data
//! structures. This shape is intentionally easy to port to Levy itself.

use levy_diag::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

#[derive(Clone, Debug)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

impl Name {
    pub fn new(text: impl Into<String>, span: Span) -> Name {
        Name { text: text.into(), span }
    }
}

#[derive(Clone, Debug)]
pub struct Ast {
    pub nodes: Vec<Node>,
    pub imports: Vec<NodeId>,
    pub items: Vec<NodeId>,
}

impl Ast {
    pub fn new() -> Ast {
        Ast { nodes: Vec::new(), imports: Vec::new(), items: Vec::new() }
    }

    pub fn add(&mut self, kind: NodeKind, span: Span) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node { id, span, kind });
        id
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    pub fn kind(&self, id: NodeId) -> &NodeKind {
        &self.nodes[id.0 as usize].kind
    }

    pub fn span(&self, id: NodeId) -> Span {
        self.nodes[id.0 as usize].span
    }

    pub fn expr(&self, id: NodeId) -> &ExprKind {
        match self.kind(id) {
            NodeKind::Expr(e) => e,
            NodeKind::ErrorExpr => &ExprKind::Error,
            _ => &ExprKind::Error,
        }
    }

    pub fn ty(&self, id: NodeId) -> Option<&TypeNode> {
        match self.kind(id) {
            NodeKind::Type(t) => Some(t),
            _ => None,
        }
    }

    pub fn pattern(&self, id: NodeId) -> Option<&PatternKind> {
        match self.kind(id) {
            NodeKind::Pattern(p) => Some(p),
            _ => None,
        }
    }

    pub fn block(&self, id: NodeId) -> Option<&Block> {
        match self.kind(id) {
            NodeKind::Block(b) => Some(b),
            _ => None,
        }
    }

    pub fn fn_decl(&self, id: NodeId) -> Option<&FnDecl> {
        match self.kind(id) {
            NodeKind::Fn(f) => Some(f),
            _ => None,
        }
    }
}

impl Default for Ast {
    fn default() -> Self {
        Ast::new()
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: NodeId,
    pub span: Span,
    pub kind: NodeKind,
}

#[derive(Clone, Debug)]
pub enum NodeKind {
    Import(ImportDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Impl(ImplDecl),
    TypeAlias(TypeAliasDecl),
    Fn(FnDecl),
    ExternBlock(ExternBlock),
    Global(GlobalDecl),
    Field(FieldDecl),
    Variant(VariantDecl),
    Param(Param),
    GenericParam(GenericParam),
    SelfParam(SelfParam),
    Type(TypeNode),
    TypeArg(TypeArgKind),
    Pattern(PatternKind),
    FieldPat(FieldPat),
    Stmt(StmtKind),
    Expr(ExprKind),
    Block(Block),
    MatchArm(MatchArm),
    FieldInit(FieldInit),
    ClosureParam(ClosureParam),
    ErrorExpr,
    ErrorStmt,
    ErrorType,
    ErrorPattern,
}

// ---------------------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ImportDecl {
    pub is_pub: bool,
    pub path: Vec<Name>,
    pub spec: ImportSpec,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ImportSpec {
    None,
    Alias(Name),
    Items(Vec<Name>),
}

#[derive(Clone, Debug)]
pub struct StructDecl {
    pub is_pub: bool,
    pub is_extern: bool,
    pub name: Name,
    pub generics: Vec<NodeId>,
    pub fields: Vec<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FieldDecl {
    pub is_pub: bool,
    pub name: Name,
    pub ty: NodeId,
    pub default: Option<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct EnumDecl {
    pub is_pub: bool,
    pub name: Name,
    pub generics: Vec<NodeId>,
    pub variants: Vec<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantDecl {
    pub name: Name,
    pub fields: VariantFields,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum VariantFields {
    Unit,
    Tuple(Vec<NodeId>),
    Struct(Vec<NodeId>),
}

#[derive(Clone, Debug)]
pub struct ImplDecl {
    pub generics: Vec<NodeId>,
    pub type_path: Vec<Name>,
    pub type_args: Vec<NodeId>,
    pub methods: Vec<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct TypeAliasDecl {
    pub is_pub: bool,
    pub name: Name,
    pub generics: Vec<NodeId>,
    pub ty: NodeId,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purity {
    Ordinary,
    Pure,
    Spec,
}

#[derive(Clone, Debug)]
pub enum FnModifier {
    None,
    Extern(Option<String>, Span),
    Export(Option<String>, Span),
    Thread(Span),
}

#[derive(Clone, Debug)]
pub struct FnDecl {
    pub is_pub: bool,
    pub modifier: FnModifier,
    pub purity: Purity,
    pub is_recursive: bool,
    pub name: Name,
    pub generics: Vec<NodeId>,
    pub self_param: Option<NodeId>,
    pub params: Vec<NodeId>,
    pub ret: Option<NodeId>,
    pub contracts: Vec<ContractClause>,
    pub body: FnBody,
    pub span: Span,
    pub signature_span: Span,
}

#[derive(Clone, Debug)]
pub enum FnBody {
    Block(NodeId),
    ExternString(String, Span),
    None,
}

#[derive(Clone, Debug)]
pub struct SelfParam {
    pub by_ref: bool,
    pub is_const: bool,
    pub ty: Option<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub is_var: bool,
    pub name: Name,
    pub ty: NodeId,
    pub default: Option<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum GenericParamKind {
    Type { name: Name, bound: Option<NodeId> },
    Const { name: Name, ty: NodeId },
}

#[derive(Clone, Debug)]
pub struct GenericParam {
    pub kind: GenericParamKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractKind {
    Requires,
    Ensures,
    EnsuresErr,
}

#[derive(Clone, Debug)]
pub enum ErrorTarget {
    Any,
    Named { qual: Vec<Name>, variant: Option<Name>, span: Span },
}

#[derive(Clone, Debug)]
pub struct ContractClause {
    pub kind: ContractKind,
    pub target: Option<ErrorTarget>,
    pub expr: NodeId,
    pub expr_span: Span,
    pub span: Span,
    pub keyword_span: Span,
}

#[derive(Clone, Debug)]
pub struct LoopContract {
    pub kind: LoopContractKind,
    pub expr: NodeId,
    pub expr_span: Span,
    pub span: Span,
    pub keyword_span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopContractKind {
    Invariant,
    Decreases,
}

#[derive(Clone, Debug)]
pub struct ExternBlock {
    pub abi: Name,
    pub members: Vec<NodeId>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    Let,
    Var,
    Const,
}

#[derive(Clone, Debug)]
pub struct GlobalDecl {
    pub is_pub: bool,
    pub kind: BindingKind,
    pub name: Name,
    pub ty: Option<NodeId>,
    pub init: Option<NodeId>,
    pub span: Span,
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrimTy {
    Bool,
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
    F32,
    F64,
    CPtr,
    Never,
}

impl PrimTy {
    pub fn name(self) -> &'static str {
        match self {
            PrimTy::Bool => "bool",
            PrimTy::I8 => "i8",
            PrimTy::I16 => "i16",
            PrimTy::I32 => "i32",
            PrimTy::I64 => "i64",
            PrimTy::Isize => "isize",
            PrimTy::U8 => "u8",
            PrimTy::U16 => "u16",
            PrimTy::U32 => "u32",
            PrimTy::U64 => "u64",
            PrimTy::Usize => "usize",
            PrimTy::F32 => "f32",
            PrimTy::F64 => "f64",
            PrimTy::CPtr => "c_ptr",
            PrimTy::Never => "never",
        }
    }
}

#[derive(Clone, Debug)]
pub enum TypeNode {
    Error,
    Prim(PrimTy),
    Path { qual: Vec<Name>, args: Vec<NodeId>, var_mode: bool },
    Ref { is_const: bool, inner: NodeId },
    Slice { is_const: bool, inner: NodeId },
    ArrayFixed { elem: NodeId, len: NodeId },
    ArraySeq { elem: NodeId, kind: SeqKind },
    Optional { inner: NodeId },
    ErrorUnion { ok: NodeId, err: NodeId },
    Tuple { elems: Vec<NodeId> },
    Fn { params: Vec<NodeId>, ret: Option<NodeId> },
    Refinement { name: Name, ty: NodeId, pred: NodeId, pred_span: Span },
    Handle { inner: NodeId },
}

#[derive(Clone, Debug)]
pub enum SeqKind {
    Frozen,
    Grow,
    GrowShrink,
    Bounded(Option<NodeId>),
}

#[derive(Clone, Debug)]
pub enum TypeArgKind {
    Type(NodeId),
    Const(NodeId),
}

// ---------------------------------------------------------------------------
// Statements, blocks, expressions
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Block {
    pub stmts: Vec<NodeId>,
    pub tail: Option<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Let { kind: BindingKind, pat: NodeId, ty: Option<NodeId>, init: Option<NodeId>, span: Span },
    Defer { body: NodeId, span: Span },
    Guard { kind: GuardKind, span: Span },
    Assert { cond: NodeId, span: Span },
    Assign { lhs: NodeId, op: AssignOp, rhs: NodeId, op_span: Span, span: Span },
    Expr { expr: NodeId, has_semi: bool, span: Span },
}

#[derive(Clone, Debug)]
pub enum GuardKind {
    Let { pat: NodeId, expr: NodeId, else_block: NodeId },
    Expr { cond: NodeId, else_block: Option<NodeId>, semi: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Eq,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
    Deref,
    Addr,
    AddrConst,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    AddWrap,
    SubWrap,
    MulWrap,
    Shl,
    Shr,
    BitAnd,
    BitOr,
    BitXor,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
    Coalesce,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::AddWrap => "+%",
            BinOp::SubWrap => "-%",
            BinOp::MulWrap => "*%",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::Coalesce => "??",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastKind {
    Checked,
    Unchecked,
}

#[derive(Clone, Debug)]
pub enum ArrayElems {
    List(Vec<NodeId>),
    Repeat(NodeId, NodeId),
}

#[derive(Clone, Debug)]
pub enum Builtin {
    Copy(NodeId),
    Default { type_args: Vec<NodeId> },
    Sizeof(NodeId),
    Spawn { contained: bool, func: Vec<Name>, type_args: Vec<NodeId>, args: Vec<NodeId> },
}

#[derive(Clone, Debug)]
pub struct ForBinding {
    pub by_ref: bool,
    pub first: Name,
    pub first_wildcard: bool,
    pub first_ty: Option<NodeId>,
    pub second: Option<Name>,
    pub second_wildcard: bool,
    pub second_ty: Option<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct MatchArm {
    pub pat: NodeId,
    pub guard: Option<NodeId>,
    pub body: NodeId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FieldInit {
    pub name: Option<Name>,
    pub value: NodeId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ClosureParam {
    pub name: Name,
    pub ty: Option<NodeId>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Error,
    IntLit { value: u64, raw: String },
    FloatLit(f64),
    CharLit(u32),
    StrLit(Vec<u8>),
    BoolLit(bool),
    NullLit,
    SelfExpr,
    Path { qual: Vec<Name>, args: Vec<NodeId> },
    StructLit { qual: Vec<Name>, args: Vec<NodeId>, fields: Vec<NodeId>, rest: bool },
    Tuple(Vec<NodeId>),
    ArrayLit(ArrayElems),
    Unary { op: UnaryOp, expr: NodeId },
    Binary { op: BinOp, lhs: NodeId, rhs: NodeId, op_span: Span },
    Cast { expr: NodeId, ty: NodeId, kind: CastKind },
    Call { callee: NodeId, args: Vec<NodeId> },
    Field { base: NodeId, name: Name },
    TupleIndex { base: NodeId, index: u32 },
    Index { base: NodeId, index: NodeId },
    Slice { base: NodeId, lo: Option<NodeId>, hi: Option<NodeId>, inclusive: bool },
    Try(NodeId),
    Bang(NodeId),
    TypeApply { base: NodeId, args: Vec<NodeId> },
    Closure { params: Vec<NodeId>, body: NodeId },
    Quant { is_forall: bool, var: Name, lo: NodeId, hi: NodeId, hi_inclusive: bool, body: NodeId },
    If { let_pat: Option<NodeId>, cond: NodeId, then_block: NodeId, else_branch: Option<NodeId> },
    Match { scrut: NodeId, arms: Vec<NodeId> },
    While { let_pat: Option<NodeId>, cond: NodeId, contracts: Vec<LoopContract>, body: NodeId },
    For {
        binding: ForBinding,
        iter: NodeId,
        range_end: Option<(NodeId, bool)>,
        contracts: Vec<LoopContract>,
        body: NodeId,
    },
    Loop { body: NodeId },
    Block(NodeId),
    Return(Option<NodeId>),
    Bail { expr: NodeId, target: Vec<Name>, target_span: Span },
    Break(Option<NodeId>),
    Continue,
    Builtin(Builtin),
}

#[derive(Clone, Debug)]
pub enum PatternKind {
    Error,
    Wildcard,
    Null,
    Bool(bool),
    IntRange { start: IntBound, end: Option<IntBound>, inclusive: bool },
    CharRange { start: u32, end: Option<u32>, inclusive: bool },
    Str(Vec<u8>),
    Tuple(Vec<NodeId>),
    Path { qual: Vec<Name>, variant: Option<Name>, sub: PatternSub },
    Or(Vec<NodeId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntBound {
    pub neg: bool,
    pub value: u64,
}

#[derive(Clone, Debug)]
pub enum PatternSub {
    None,
    Tuple(Vec<NodeId>),
    Struct { fields: Vec<NodeId>, rest: bool },
}

#[derive(Clone, Debug)]
pub struct FieldPat {
    pub name: Name,
    pub pat: Option<NodeId>,
    pub span: Span,
}

// ---------------------------------------------------------------------------
// Deterministic AST dump used by `--emit-ast` and snapshot tests.
// ---------------------------------------------------------------------------

pub fn dump_ast(ast: &Ast) -> String {
    let mut out = String::new();
    out.push_str("Program\n");
    for &id in &ast.imports {
        dump_node(ast, id, 1, &mut out);
    }
    for &id in &ast.items {
        dump_node(ast, id, 1, &mut out);
    }
    out
}

fn ind(n: usize, out: &mut String) {
    for _ in 0..n {
        out.push_str("  ");
    }
}

fn names(qual: &[Name]) -> String {
    qual.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("::")
}

fn dump_node(ast: &Ast, id: NodeId, depth: usize, out: &mut String) {
    ind(depth, out);
    match ast.kind(id) {
        NodeKind::Import(imp) => {
            out.push_str(&format!(
                "Import {}{}{}\n",
                if imp.is_pub { "pub " } else { "" },
                names(&imp.path),
                match &imp.spec {
                    ImportSpec::None => String::new(),
                    ImportSpec::Alias(a) => format!(" as {}", a.text),
                    ImportSpec::Items(items) => format!(
                        "::{{{}}}",
                        items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                }
            ));
        }
        NodeKind::Struct(s) => {
            out.push_str(&format!(
                "Struct {} {}generics={}\n",
                s.name.text,
                if s.is_extern { "extern " } else { "" },
                s.generics.len()
            ));
            for &g in &s.generics {
                dump_node(ast, g, depth + 1, out);
            }
            for &f in &s.fields {
                dump_node(ast, f, depth + 1, out);
            }
        }
        NodeKind::Field(f) => {
            out.push_str(&format!("Field {}{}\n", if f.is_pub { "pub " } else { "" }, f.name.text));
            dump_node(ast, f.ty, depth + 1, out);
            if let Some(d) = f.default {
                out.push_str("default\n");
                dump_node(ast, d, depth + 1, out);
            }
        }
        NodeKind::Enum(e) => {
            out.push_str(&format!("Enum {} generics={}\n", e.name.text, e.generics.len()));
            for &g in &e.generics {
                dump_node(ast, g, depth + 1, out);
            }
            for &v in &e.variants {
                dump_node(ast, v, depth + 1, out);
            }
        }
        NodeKind::Variant(v) => {
            out.push_str(&format!("Variant {}", v.name.text));
            match &v.fields {
                VariantFields::Unit => out.push('\n'),
                VariantFields::Tuple(fs) => {
                    out.push_str(" tuple\n");
                    for &f in fs {
                        dump_node(ast, f, depth + 1, out);
                    }
                }
                VariantFields::Struct(fs) => {
                    out.push_str(" struct\n");
                    for &f in fs {
                        dump_node(ast, f, depth + 1, out);
                    }
                }
            }
        }
        NodeKind::Impl(i) => {
            out.push_str(&format!("Impl {} generics={}\n", names(&i.type_path), i.generics.len()));
            for &g in &i.generics {
                dump_node(ast, g, depth + 1, out);
            }
            for &t in &i.type_args {
                dump_node(ast, t, depth + 1, out);
            }
            for &m in &i.methods {
                dump_node(ast, m, depth + 1, out);
            }
        }
        NodeKind::TypeAlias(t) => {
            out.push_str(&format!("TypeAlias {} generics={}\n", t.name.text, t.generics.len()));
            for &g in &t.generics {
                dump_node(ast, g, depth + 1, out);
            }
            dump_node(ast, t.ty, depth + 1, out);
        }
        NodeKind::Fn(f) => {
            out.push_str(&format!(
                "Fn {}{}{}{}fn {} generics={} self={}\n",
                if f.is_pub { "pub " } else { "" },
                match &f.modifier {
                    FnModifier::None => String::new(),
                    FnModifier::Extern(_, _) => "extern ".to_string(),
                    FnModifier::Export(_, _) => "export ".to_string(),
                    FnModifier::Thread(_) => "thread ".to_string(),
                },
                match f.purity {
                    Purity::Ordinary => "",
                    Purity::Pure => "pure ",
                    Purity::Spec => "spec ",
                },
                if f.is_recursive { "recursive " } else { "" },
                f.name.text,
                f.generics.len(),
                f.self_param.is_some()
            ));
            for &g in &f.generics {
                dump_node(ast, g, depth + 1, out);
            }
            if let Some(s) = f.self_param {
                dump_node(ast, s, depth + 1, out);
            }
            for &p in &f.params {
                dump_node(ast, p, depth + 1, out);
            }
            if let Some(r) = f.ret {
                ind(depth + 1, out);
                out.push_str("returns\n");
                dump_node(ast, r, depth + 2, out);
            }
            for c in &f.contracts {
                ind(depth + 1, out);
                out.push_str(&format!(
                    "Contract {}{}\n",
                    match c.kind {
                        ContractKind::Requires => "requires",
                        ContractKind::Ensures => "ensures",
                        ContractKind::EnsuresErr => "ensures_err",
                    },
                    match &c.target {
                        None => String::new(),
                        Some(ErrorTarget::Any) => " _".to_string(),
                        Some(ErrorTarget::Named { qual, variant, .. }) => format!(
                            " {}{}",
                            names(qual),
                            variant.as_ref().map(|v| format!(".{}", v.text)).unwrap_or_default()
                        ),
                    }
                ));
                dump_node(ast, c.expr, depth + 2, out);
            }
            match &f.body {
                FnBody::Block(b) => dump_node(ast, *b, depth + 1, out),
                FnBody::ExternString(s, _) => {
                    ind(depth + 1, out);
                    out.push_str(&format!("Body = {:?}\n", s));
                }
                FnBody::None => {
                    ind(depth + 1, out);
                    out.push_str("Body ;\n");
                }
            }
        }
        NodeKind::ExternBlock(e) => {
            out.push_str(&format!("ExternBlock {:?}\n", e.abi.text));
            for &m in &e.members {
                dump_node(ast, m, depth + 1, out);
            }
        }
        NodeKind::Global(g) => {
            out.push_str(&format!(
                "Global {}{} {}\n",
                if g.is_pub { "pub " } else { "" },
                match g.kind {
                    BindingKind::Let => "let",
                    BindingKind::Var => "var",
                    BindingKind::Const => "const",
                },
                g.name.text
            ));
            if let Some(t) = g.ty {
                dump_node(ast, t, depth + 1, out);
            }
            if let Some(i) = g.init {
                dump_node(ast, i, depth + 1, out);
            }
        }
        NodeKind::Param(p) => {
            out.push_str(&format!("Param {}{}\n", if p.is_var { "var " } else { "" }, p.name.text));
            dump_node(ast, p.ty, depth + 1, out);
            if let Some(d) = p.default {
                out.push_str("default\n");
                dump_node(ast, d, depth + 1, out);
            }
        }
        NodeKind::GenericParam(g) => {
            out.push_str("GenericParam ");
            match &g.kind {
                GenericParamKind::Type { name, bound } => {
                    out.push_str(&format!("type {}", name.text));
                    if let Some(b) = bound {
                        out.push_str(" bound\n");
                        dump_node(ast, *b, depth + 1, out);
                    } else {
                        out.push('\n');
                    }
                }
                GenericParamKind::Const { name, ty } => {
                    out.push_str(&format!("const {}\n", name.text));
                    dump_node(ast, *ty, depth + 1, out);
                }
            }
        }
        NodeKind::SelfParam(s) => {
            out.push_str(&format!(
                "SelfParam {}{}\n",
                if s.by_ref { "&" } else { "" },
                if s.is_const { "const " } else { "" }
            ));
            if let Some(t) = s.ty {
                dump_node(ast, t, depth + 1, out);
            }
        }
        NodeKind::Type(t) => dump_type(ast, t, depth, out),
        NodeKind::TypeArg(t) => {
            match t {
                TypeArgKind::Type(ty) => {
                    out.push_str("TypeArg\n");
                    dump_node(ast, *ty, depth + 1, out);
                }
                TypeArgKind::Const(e) => {
                    out.push_str("TypeArg const\n");
                    dump_node(ast, *e, depth + 1, out);
                }
            }
        }
        NodeKind::Pattern(p) => dump_pattern(ast, p, depth, out),
        NodeKind::FieldPat(f) => {
            out.push_str(&format!("FieldPat {}", f.name.text));
            if let Some(p) = f.pat {
                out.push('\n');
                dump_node(ast, p, depth + 1, out);
            } else {
                out.push('\n');
            }
        }
        NodeKind::Stmt(s) => dump_stmt(ast, s, depth, out),
        NodeKind::Expr(e) => dump_expr(ast, e, depth, out),
        NodeKind::Block(b) => {
            out.push_str("Block\n");
            for &s in &b.stmts {
                dump_node(ast, s, depth + 1, out);
            }
            if let Some(t) = b.tail {
                ind(depth + 1, out);
                out.push_str("Tail\n");
                dump_node(ast, t, depth + 2, out);
            }
        }
        NodeKind::MatchArm(a) => {
            out.push_str("Arm\n");
            dump_node(ast, a.pat, depth + 1, out);
            if let Some(g) = a.guard {
                ind(depth + 1, out);
                out.push_str("guard\n");
                dump_node(ast, g, depth + 2, out);
            }
            ind(depth + 1, out);
            out.push_str("body\n");
            dump_node(ast, a.body, depth + 2, out);
        }
        NodeKind::FieldInit(f) => {
            out.push_str(&format!(
                "FieldInit {}\n",
                f.name.as_ref().map(|n| n.text.as_str()).unwrap_or("(shorthand)")
            ));
            dump_node(ast, f.value, depth + 1, out);
        }
        NodeKind::ClosureParam(p) => {
            out.push_str(&format!("ClosureParam {}\n", p.name.text));
            if let Some(t) = p.ty {
                dump_node(ast, t, depth + 1, out);
            }
        }
        NodeKind::ErrorExpr => out.push_str("ErrorExpr\n"),
        NodeKind::ErrorStmt => out.push_str("ErrorStmt\n"),
        NodeKind::ErrorType => out.push_str("ErrorType\n"),
        NodeKind::ErrorPattern => out.push_str("ErrorPattern\n"),
    }
}

fn dump_type(ast: &Ast, t: &TypeNode, depth: usize, out: &mut String) {
    match t {
        TypeNode::Error => out.push_str("Type Error\n"),
        TypeNode::Prim(p) => out.push_str(&format!("Type {}\n", p.name())),
        TypeNode::Path { qual, args, var_mode } => {
            out.push_str(&format!(
                "Type {}{} args={}\n",
                names(qual),
                if *var_mode { ".." } else { "" },
                args.len()
            ));
            for &a in args {
                dump_node(ast, a, depth + 1, out);
            }
        }
        TypeNode::Ref { is_const, inner } => {
            out.push_str(&format!("Type &{}\n", if *is_const { "const " } else { "" }));
            dump_node(ast, *inner, depth + 1, out);
        }
        TypeNode::Slice { is_const, inner } => {
            out.push_str(&format!("Type [:]{}", if *is_const { "const " } else { "" }));
            out.push('\n');
            dump_node(ast, *inner, depth + 1, out);
        }
        TypeNode::ArrayFixed { elem, len } => {
            out.push_str("Type ArrayFixed\n");
            dump_node(ast, *elem, depth + 1, out);
            out.push_str("len\n");
            dump_node(ast, *len, depth + 1, out);
        }
        TypeNode::ArraySeq { elem, kind } => {
            out.push_str(&format!(
                "Type {}\n",
                match kind {
                    SeqKind::Frozen => "[]",
                    SeqKind::Grow => "[+]",
                    SeqKind::GrowShrink => "[+-]",
                    SeqKind::Bounded(None) => "[..]",
                    SeqKind::Bounded(Some(_)) => "[..N]",
                }
            ));
            if let SeqKind::Bounded(Some(n)) = kind {
                out.push_str("bound\n");
                dump_node(ast, *n, depth + 1, out);
            }
            dump_node(ast, *elem, depth + 1, out);
        }
        TypeNode::Optional { inner } => {
            out.push_str("Type Optional\n");
            dump_node(ast, *inner, depth + 1, out);
        }
        TypeNode::ErrorUnion { ok, err } => {
            out.push_str("Type ErrorUnion\n");
            dump_node(ast, *ok, depth + 1, out);
            dump_node(ast, *err, depth + 1, out);
        }
        TypeNode::Tuple { elems } => {
            out.push_str(&format!("Type Tuple len={}\n", elems.len()));
            for &e in elems {
                dump_node(ast, e, depth + 1, out);
            }
        }
        TypeNode::Fn { params, ret } => {
            out.push_str(&format!("Type Fn params={}\n", params.len()));
            for &p in params {
                dump_node(ast, p, depth + 1, out);
            }
            if let Some(r) = ret {
                out.push_str("ret\n");
                dump_node(ast, *r, depth + 1, out);
            }
        }
        TypeNode::Refinement { name, ty, pred, .. } => {
            out.push_str(&format!("Type Refinement {}\n", name.text));
            dump_node(ast, *ty, depth + 1, out);
            dump_node(ast, *pred, depth + 1, out);
        }
        TypeNode::Handle { inner } => {
            out.push_str("Type Handle\n");
            dump_node(ast, *inner, depth + 1, out);
        }
    }
}

fn dump_pattern(ast: &Ast, p: &PatternKind, depth: usize, out: &mut String) {
    match p {
        PatternKind::Error => out.push_str("Pat Error\n"),
        PatternKind::Wildcard => out.push_str("Pat _\n"),
        PatternKind::Null => out.push_str("Pat null\n"),
        PatternKind::Bool(b) => out.push_str(&format!("Pat {}\n", b)),
        PatternKind::IntRange { start, end, inclusive } => {
            out.push_str(&format!(
                "Pat int {}{}{}{}\n",
                if start.neg { "-" } else { "" },
                start.value,
                if end.is_some() { if *inclusive { "..=" } else { ".." } } else { "" },
                end.map(|e| format!("{}{}", if e.neg { "-" } else { "" }, e.value))
                    .unwrap_or_default()
            ));
        }
        PatternKind::CharRange { start, end, inclusive } => {
            out.push_str(&format!(
                "Pat char {}{}{}\n",
                start,
                if end.is_some() { if *inclusive { "..=" } else { ".." } } else { "" },
                end.map(|e| e.to_string()).unwrap_or_default()
            ));
        }
        PatternKind::Str(b) => out.push_str(&format!("Pat str {:?}\n", String::from_utf8_lossy(b))),
        PatternKind::Tuple(ps) => {
            out.push_str(&format!("Pat tuple len={}\n", ps.len()));
            for &x in ps {
                dump_node(ast, x, depth + 1, out);
            }
        }
        PatternKind::Path { qual, variant, sub } => {
            out.push_str(&format!(
                "Pat {}{}",
                names(qual),
                variant.as_ref().map(|v| format!(".{}", v.text)).unwrap_or_default()
            ));
            match sub {
                PatternSub::None => out.push('\n'),
                PatternSub::Tuple(ps) => {
                    out.push_str(" tuple\n");
                    for &x in ps {
                        dump_node(ast, x, depth + 1, out);
                    }
                }
                PatternSub::Struct { fields, rest } => {
                    out.push_str(&format!(" struct rest={}\n", rest));
                    for &x in fields {
                        dump_node(ast, x, depth + 1, out);
                    }
                }
            }
        }
        PatternKind::Or(ps) => {
            out.push_str("Pat or\n");
            for &x in ps {
                dump_node(ast, x, depth + 1, out);
            }
        }
    }
}

fn dump_stmt(ast: &Ast, s: &StmtKind, depth: usize, out: &mut String) {
    match s {
        StmtKind::Let { kind, pat, ty, init, .. } => {
            out.push_str(&format!(
                "Stmt {} ",
                match kind {
                    BindingKind::Let => "let",
                    BindingKind::Var => "var",
                    BindingKind::Const => "const",
                }
            ));
            out.push('\n');
            dump_node(ast, *pat, depth + 1, out);
            if let Some(t) = ty {
                dump_node(ast, *t, depth + 1, out);
            }
            if let Some(i) = init {
                dump_node(ast, *i, depth + 1, out);
            }
        }
        StmtKind::Defer { body, .. } => {
            out.push_str("Stmt defer\n");
            dump_node(ast, *body, depth + 1, out);
        }
        StmtKind::Guard { kind, .. } => {
            out.push_str("Stmt guard\n");
            match kind {
                GuardKind::Let { pat, expr, else_block } => {
                    dump_node(ast, *pat, depth + 1, out);
                    dump_node(ast, *expr, depth + 1, out);
                    dump_node(ast, *else_block, depth + 1, out);
                }
                GuardKind::Expr { cond, else_block, semi } => {
                    out.push_str(&format!("semi={}\n", semi));
                    dump_node(ast, *cond, depth + 1, out);
                    if let Some(b) = else_block {
                        dump_node(ast, *b, depth + 1, out);
                    }
                }
            }
        }
        StmtKind::Assert { cond, .. } => {
            out.push_str("Stmt assert\n");
            dump_node(ast, *cond, depth + 1, out);
        }
        StmtKind::Assign { lhs, op, rhs, .. } => {
            out.push_str(&format!(
                "Stmt assign {:?}\n",
                op
            ));
            dump_node(ast, *lhs, depth + 1, out);
            dump_node(ast, *rhs, depth + 1, out);
        }
        StmtKind::Expr { expr, has_semi, .. } => {
            out.push_str(&format!("Stmt expr semi={}\n", has_semi));
            dump_node(ast, *expr, depth + 1, out);
        }
    }
}

fn dump_expr(ast: &Ast, e: &ExprKind, depth: usize, out: &mut String) {
    match e {
        ExprKind::Error => out.push_str("Expr Error\n"),
        ExprKind::IntLit { value, raw } => out.push_str(&format!("Expr int {} ({})\n", value, raw)),
        ExprKind::FloatLit(v) => out.push_str(&format!("Expr float {}\n", v)),
        ExprKind::CharLit(v) => out.push_str(&format!("Expr char {}\n", v)),
        ExprKind::StrLit(b) => out.push_str(&format!("Expr str {:?}\n", String::from_utf8_lossy(b))),
        ExprKind::BoolLit(b) => out.push_str(&format!("Expr bool {}\n", b)),
        ExprKind::NullLit => out.push_str("Expr null\n"),
        ExprKind::SelfExpr => out.push_str("Expr self\n"),
        ExprKind::Path { qual, args } => {
            out.push_str(&format!("Expr path {} args={}\n", names(qual), args.len()));
            for &a in args {
                dump_node(ast, a, depth + 1, out);
            }
        }
        ExprKind::StructLit { qual, args, fields, rest } => {
            out.push_str(&format!(
                "Expr struct {} args={} rest={}\n",
                names(qual),
                args.len(),
                rest
            ));
            for &a in args {
                dump_node(ast, a, depth + 1, out);
            }
            for &f in fields {
                dump_node(ast, f, depth + 1, out);
            }
        }
        ExprKind::Tuple(es) => {
            out.push_str(&format!("Expr tuple len={}\n", es.len()));
            for &x in es {
                dump_node(ast, x, depth + 1, out);
            }
        }
        ExprKind::ArrayLit(elems) => match elems {
            ArrayElems::List(es) => {
                out.push_str(&format!("Expr array list len={}\n", es.len()));
                for &x in es {
                    dump_node(ast, x, depth + 1, out);
                }
            }
            ArrayElems::Repeat(e, n) => {
                out.push_str("Expr array repeat\n");
                dump_node(ast, *e, depth + 1, out);
                dump_node(ast, *n, depth + 1, out);
            }
        },
        ExprKind::Unary { op, expr } => {
            out.push_str(&format!("Expr unary {:?}\n", op));
            dump_node(ast, *expr, depth + 1, out);
        }
        ExprKind::Binary { op, lhs, rhs, .. } => {
            out.push_str(&format!("Expr binary {}\n", op.symbol()));
            dump_node(ast, *lhs, depth + 1, out);
            dump_node(ast, *rhs, depth + 1, out);
        }
        ExprKind::Cast { expr, ty, kind } => {
            out.push_str(&format!("Expr cast {:?}\n", kind));
            dump_node(ast, *expr, depth + 1, out);
            dump_node(ast, *ty, depth + 1, out);
        }
        ExprKind::Call { callee, args } => {
            out.push_str(&format!("Expr call args={}\n", args.len()));
            dump_node(ast, *callee, depth + 1, out);
            for &a in args {
                dump_node(ast, a, depth + 1, out);
            }
        }
        ExprKind::Field { base, name } => {
            out.push_str(&format!("Expr field {}\n", name.text));
            dump_node(ast, *base, depth + 1, out);
        }
        ExprKind::TupleIndex { base, index } => {
            out.push_str(&format!("Expr tuple_index {}\n", index));
            dump_node(ast, *base, depth + 1, out);
        }
        ExprKind::Index { base, index } => {
            out.push_str("Expr index\n");
            dump_node(ast, *base, depth + 1, out);
            dump_node(ast, *index, depth + 1, out);
        }
        ExprKind::Slice { base, lo, hi, inclusive } => {
            out.push_str(&format!("Expr slice inclusive={}\n", inclusive));
            dump_node(ast, *base, depth + 1, out);
            if let Some(l) = lo {
                dump_node(ast, *l, depth + 1, out);
            }
            if let Some(h) = hi {
                dump_node(ast, *h, depth + 1, out);
            }
        }
        ExprKind::Try(e) => {
            out.push_str("Expr ?\n");
            dump_node(ast, *e, depth + 1, out);
        }
        ExprKind::Bang(e) => {
            out.push_str("Expr !\n");
            dump_node(ast, *e, depth + 1, out);
        }
        ExprKind::TypeApply { base, args } => {
            out.push_str(&format!("Expr type_apply args={}\n", args.len()));
            dump_node(ast, *base, depth + 1, out);
            for &a in args {
                dump_node(ast, a, depth + 1, out);
            }
        }
        ExprKind::Closure { params, body } => {
            out.push_str(&format!("Expr closure params={}\n", params.len()));
            for &p in params {
                dump_node(ast, p, depth + 1, out);
            }
            dump_node(ast, *body, depth + 1, out);
        }
        ExprKind::Quant { is_forall, var, lo, hi, hi_inclusive, body } => {
            out.push_str(&format!(
                "Expr {} {} in ..{}={}\n",
                if *is_forall { "forall" } else { "exists" },
                var.text,
                if *hi_inclusive { "=" } else { "" },
                ""
            ));
            dump_node(ast, *lo, depth + 1, out);
            dump_node(ast, *hi, depth + 1, out);
            dump_node(ast, *body, depth + 1, out);
        }
        ExprKind::If { let_pat, cond, then_block, else_branch } => {
            out.push_str(&format!("Expr if let={}\n", let_pat.is_some()));
            if let Some(p) = let_pat {
                dump_node(ast, *p, depth + 1, out);
            }
            dump_node(ast, *cond, depth + 1, out);
            dump_node(ast, *then_block, depth + 1, out);
            if let Some(e) = else_branch {
                dump_node(ast, *e, depth + 1, out);
            }
        }
        ExprKind::Match { scrut, arms } => {
            out.push_str(&format!("Expr match arms={}\n", arms.len()));
            dump_node(ast, *scrut, depth + 1, out);
            for &a in arms {
                dump_node(ast, a, depth + 1, out);
            }
        }
        ExprKind::While { let_pat, cond, contracts, body } => {
            out.push_str(&format!(
                "Expr while let={} contracts={}\n",
                let_pat.is_some(),
                contracts.len()
            ));
            if let Some(p) = let_pat {
                dump_node(ast, *p, depth + 1, out);
            }
            dump_node(ast, *cond, depth + 1, out);
            for c in contracts {
                ind(depth + 1, out);
                out.push_str(&format!(
                    "LoopContract {}\n",
                    if c.kind == LoopContractKind::Invariant { "invariant" } else { "decreases" }
                ));
                dump_node(ast, c.expr, depth + 2, out);
            }
            dump_node(ast, *body, depth + 1, out);
        }
        ExprKind::For { binding, iter, range_end, contracts, body } => {
            out.push_str(&format!(
                "Expr for {}{} contracts={}\n",
                if binding.by_ref { "&" } else { "" },
                binding.first.text,
                contracts.len()
            ));
            if let Some(second) = &binding.second {
                ind(depth + 1, out);
                out.push_str(&format!("binding2 {}\n", second.text));
            }
            dump_node(ast, *iter, depth + 1, out);
            if let Some((r, _)) = range_end {
                ind(depth + 1, out);
                out.push_str("range_end\n");
                dump_node(ast, *r, depth + 2, out);
            }
            for c in contracts {
                ind(depth + 1, out);
                out.push_str(&format!(
                    "LoopContract {}\n",
                    if c.kind == LoopContractKind::Invariant { "invariant" } else { "decreases" }
                ));
                dump_node(ast, c.expr, depth + 2, out);
            }
            dump_node(ast, *body, depth + 1, out);
        }
        ExprKind::Loop { body } => {
            out.push_str("Expr loop\n");
            dump_node(ast, *body, depth + 1, out);
        }
        ExprKind::Block(b) => {
            out.push_str("Expr block\n");
            dump_node(ast, *b, depth + 1, out);
        }
        ExprKind::Return(e) => {
            out.push_str("Expr return\n");
            if let Some(x) = e {
                dump_node(ast, *x, depth + 1, out);
            }
        }
        ExprKind::Bail { expr, target, .. } => {
            out.push_str(&format!("Expr bail to {}\n", names(target)));
            dump_node(ast, *expr, depth + 1, out);
        }
        ExprKind::Break(e) => {
            out.push_str("Expr break\n");
            if let Some(x) = e {
                dump_node(ast, *x, depth + 1, out);
            }
        }
        ExprKind::Continue => out.push_str("Expr continue\n"),
        ExprKind::Builtin(b) => match b {
            Builtin::Copy(e) => {
                out.push_str("Expr builtin copy\n");
                dump_node(ast, *e, depth + 1, out);
            }
            Builtin::Default { type_args } => {
                out.push_str(&format!("Expr builtin default args={}\n", type_args.len()));
                for &a in type_args {
                    dump_node(ast, a, depth + 1, out);
                }
            }
            Builtin::Sizeof(t) => {
                out.push_str("Expr builtin sizeof\n");
                dump_node(ast, *t, depth + 1, out);
            }
            Builtin::Spawn { contained, func, type_args, args } => {
                out.push_str(&format!(
                    "Expr builtin {} {} args={}\n",
                    if *contained { "spawn_contained" } else { "spawn" },
                    names(func),
                    args.len()
                ));
                for &a in type_args {
                    dump_node(ast, a, depth + 1, out);
                }
                for &a in args {
                    dump_node(ast, a, depth + 1, out);
                }
            }
        },
    }
}
