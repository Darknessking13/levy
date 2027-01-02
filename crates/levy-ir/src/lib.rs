//! Typed lowering IR for the M5 executable subset (and a clean landing pad
//! for later milestones). Spans are retained on every node so the C backend
//! can emit `#line` directives.

use levy_ast::{AssignOp, BinOp, UnaryOp};
use levy_diag::{Diagnostic, Span};
use std::collections::{HashMap, HashSet};
use levy_ast::Purity;
use levy_sema::types::{
    BuiltinKind, CheckedProgram, DefKind, FnInfo, FnLinkage, IntTy, LocalId, Resolution, SeqKindTy, Ty,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IrType {
    Unit,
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
    SliceU8,
    Never,
    /// Index into `IrProgram::aggregates` (struct, tuple, or fixed enum).
    Agg(u32),
    /// Pointer/reference `&T` / `&const T`, index into `IrProgram::refs`.
    Ref(u32),
    /// Queue handle, index into `IrProgram::queue_types`.
    Queue(u32),
    Sender(u32),
    Receiver(u32),
    /// OS thread handle (monotonic i64 id).
    Thread,
}

impl IrType {
    pub fn is_signed(self) -> bool {
        matches!(self, IrType::I8 | IrType::I16 | IrType::I32 | IrType::I64 | IrType::Isize)
    }
    pub fn is_unsigned(self) -> bool {
        matches!(self, IrType::U8 | IrType::U16 | IrType::U32 | IrType::U64 | IrType::Usize)
    }
    pub fn is_int(self) -> bool {
        self.is_signed() || self.is_unsigned()
    }
    pub fn is_float(self) -> bool {
        matches!(self, IrType::F32 | IrType::F64)
    }
}

pub fn map_ty(ty: &Ty) -> Option<IrType> {
    Some(match ty.strip_refined() {
        Ty::Unit => IrType::Unit,
        Ty::Bool => IrType::Bool,
        Ty::Int(IntTy::I8) => IrType::I8,
        Ty::Int(IntTy::I16) => IrType::I16,
        Ty::Int(IntTy::I32) => IrType::I32,
        Ty::Int(IntTy::I64) => IrType::I64,
        Ty::Int(IntTy::Isize) => IrType::Isize,
        Ty::Int(IntTy::U8) => IrType::U8,
        Ty::Int(IntTy::U16) => IrType::U16,
        Ty::Int(IntTy::U32) => IrType::U32,
        Ty::Int(IntTy::U64) => IrType::U64,
        Ty::Int(IntTy::Usize) => IrType::Usize,
        Ty::Float(levy_sema::types::FloatTy::F32) => IrType::F32,
        Ty::Float(levy_sema::types::FloatTy::F64) => IrType::F64,
        Ty::CPtr => IrType::CPtr,
        Ty::Never => IrType::Never,
        Ty::Slice { inner, .. } if matches!(inner.strip_refined(), Ty::Int(IntTy::U8)) => {
            IrType::SliceU8
        }
        Ty::Error => return None,
        _ => return None,
    })
}

#[derive(Clone, Debug)]
pub struct IrField {
    pub name: String,
    pub ty: IrType,
    pub offset: u64,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct IrVariant {
    pub name: String,
    pub fields: Vec<IrField>,
    pub payload_size: u64,
}

#[derive(Clone, Debug)]
pub enum IrAggKind {
    Struct { def_id: u32, name: String, is_extern: bool, fields: Vec<IrField> },
    Tuple { fields: Vec<IrField> },
    Enum {
        def_id: u32,
        name: String,
        variants: Vec<IrVariant>,
        tag_size: u64,
        payload_offset: u64,
        payload_size: u64,
    },
    /// Fixed array `[T; N]`, stored inline in packed declaration order bytes.
    Array { elem: IrType, elem_size: u64, len: u64 },
    /// Bounded array `[..N]T` or `[..]T`: length prefix followed by inline data.
    Bounded { elem: IrType, elem_size: u64, cap: u64, len_size: u64 },
    /// Slice `[:]T` / `[:]const T`: ABI-compatible with `levy_slice`.
    Slice { elem: IrType, elem_size: u64, is_const: bool },
    /// Runtime-sized sequence `[]T`, `[..]T`, `[+]T`, `[+-]T`: 32-byte
    /// header `{ data @0, len @8, cap @16, stack_id @24 }`.
    DynArray { elem: IrType, elem_size: u64, seq: DynSeqKind },
    /// Optional `T?`: tag byte at 0 (`1` = Some), payload at `payload_offset`.
    /// For handle payloads (`T@?`) no tag is stored: the payload occupies the
    /// whole 16-byte aggregate and `gen == 0` (at offset 12) denotes null.
    Optional { inner: IrType, inner_size: u64, payload_offset: u64, niche: bool },
    /// Generational handle `T@`: 16 bytes `{ pool_id u64 @0, index u32 @8,
    /// gen u32 @12 }`.
    Handle,
    /// Pool header: 40 bytes `{ base @0, len @8, free_head @16, pool_id @24,
    /// stack_idx @32 }`. Element storage lives on the pool's data stack.
    Pool { elem: IrType, elem_size: u64 },
    /// Error union `T ! E`: tag byte at 0 (`1` = Ok), payload at `payload_offset`.
    ErrorUnion {
        ok: IrType,
        ok_size: u64,
        err: IrType,
        err_size: u64,
        payload_offset: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DynSeqKind {
    Frozen,
    Grow,
    GrowShrink,
    BoundedRuntime,
}

#[derive(Clone, Copy, Debug)]
pub struct ArrayLikeInfo {
    pub elem: IrType,
    pub elem_size: u64,
    pub kind: ArrayLikeKind,
}

#[derive(Clone, Copy, Debug)]
pub enum ArrayLikeKind {
    Fixed(u64),
    Bounded { cap: u64, len_size: u64 },
    Slice,
    DynArray { seq: DynSeqKind },
}

/// Describe an array/slice IR type. `SliceU8` is the built-in byte-slice fast
/// path; all other array-like types are interned in the aggregate table.
pub fn array_like_info(aggs: &[IrAgg], ty: IrType) -> Option<ArrayLikeInfo> {
    if ty == IrType::SliceU8 {
        return Some(ArrayLikeInfo {
            elem: IrType::U8,
            elem_size: 1,
            kind: ArrayLikeKind::Slice,
        });
    }
    let IrType::Agg(i) = ty else { return None };
    match &aggs.get(i as usize)?.kind {
        IrAggKind::Array { elem, elem_size, len } => Some(ArrayLikeInfo {
            elem: *elem,
            elem_size: *elem_size,
            kind: ArrayLikeKind::Fixed(*len),
        }),
        IrAggKind::Bounded { elem, elem_size, cap, len_size } => Some(ArrayLikeInfo {
            elem: *elem,
            elem_size: *elem_size,
            kind: ArrayLikeKind::Bounded { cap: *cap, len_size: *len_size },
        }),
        IrAggKind::Slice { elem, elem_size, .. } => Some(ArrayLikeInfo {
            elem: *elem,
            elem_size: *elem_size,
            kind: ArrayLikeKind::Slice,
        }),
        IrAggKind::DynArray { elem, elem_size, seq } => Some(ArrayLikeInfo {
            elem: *elem,
            elem_size: *elem_size,
            kind: ArrayLikeKind::DynArray { seq: *seq },
        }),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct IrAgg {
    pub c_name: String,
    pub size: u64,
    pub align: u64,
    pub kind: IrAggKind,
}

#[derive(Clone, Debug)]
pub struct IrRef {
    pub inner: IrType,
    pub is_const: bool,
}

#[derive(Clone, Debug)]
pub struct IrQueue {
    pub elem: IrType,
    pub elem_size: u64,
}

#[derive(Clone, Debug)]
pub struct IrGlobal {
    pub def_id: u32,
    pub module: usize,
    pub name: String,
    pub c_field: String,
    pub ty: IrType,
    pub mutable: bool,
    pub init: Option<IrExpr>,
}

#[derive(Clone, Debug)]
pub enum IrPlace {
    Local(u32, IrType),
    Field { base: Box<IrPlace>, offset: u64, ty: IrType },
    TupleIndex { base: Box<IrPlace>, index: u32, offset: u64, ty: IrType },
    Index { base: Box<IrPlace>, index: Box<IrExpr>, elem_size: u64, checked: bool, ty: IrType },
    /// `*ptr` as an assignable place (through `&T` / `&mut T`).
    Deref { base: Box<IrExpr>, ty: IrType },
    /// `pool[handle]` as an assignable place (runtime checked lookup).
    PoolIndex { pool: Box<IrExpr>, handle: Box<IrExpr>, elem_size: u64, ty: IrType },
    Global { def_id: u32, ty: IrType },
}

impl IrPlace {
    pub fn ty(&self) -> IrType {
        match self {
            IrPlace::Local(_, t) => *t,
            IrPlace::Field { ty, .. } => *ty,
            IrPlace::TupleIndex { ty, .. } => *ty,
            IrPlace::Index { ty, .. } => *ty,
            IrPlace::Deref { ty, .. } => *ty,
            IrPlace::PoolIndex { ty, .. } => *ty,
            IrPlace::Global { ty, .. } => *ty,
        }
    }
}

#[derive(Clone, Debug)]
pub enum IrPattern {
    Wildcard,
    Bool(bool),
    IntRange { start: i128, end: Option<i128>, inclusive: bool },
    Str(usize),
    Bind { local: u32, inner: Option<Box<IrPattern>> },
    Tuple(Vec<IrPattern>),
    Enum { variant: u32, fields: Vec<IrPattern> },
    Some(Box<IrPattern>),
    Null,
    Ok(Box<IrPattern>),
    Err(Box<IrPattern>),
    Or(Vec<IrPattern>),
}

#[derive(Clone, Debug)]
pub struct IrArm {
    pub pat: IrPattern,
    pub guard: Option<IrExpr>,
    pub body: IrExpr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct IrLocal {
    pub id: u32,
    pub name: String,
    pub ty: IrType,
    pub span: Span,
    pub is_param: bool,
    pub fn_node: u32,
    /// Static data-stack id for non-fixed locals; `None` for ordinary locals.
    /// `Some(u32::MAX)` is the hidden NRVO destination stack parameter.
    pub stack_id: Option<u32>,
    /// True when ownership of a `Sender`/`Receiver` local was moved out
    /// (spawn/put/let/return), so codegen must not release it on scope exit.
    pub moved: bool,
}

#[derive(Clone, Debug)]
pub struct IrParam {
    pub local: u32,
    pub ty: IrType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrContractKind {
    Requires,
    Ensures,
    EnsuresErr,
    Invariant,
    Decreases,
    Refinement,
    Assert,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrCheckGate {
    /// Checked in `requires` and `full` modes (preconditions + parameter refinements).
    Requires,
    /// Checked only in `full` mode.
    Full,
    /// Assertions are always active, even in `off` mode (C14).
    Assert,
}

#[derive(Clone, Debug)]
pub struct IrContract {
    pub fn_name: String,
    pub expr: String,
    pub span: Span,
    pub kind: IrContractKind,
    pub gate: IrCheckGate,
}

#[derive(Clone, Debug)]
pub struct IrPostCheck {
    pub id: u32,
    pub cond: IrExpr,
    /// For `ensures_err Enum.Variant`, the error enum variant index to match.
    pub target_variant: Option<u32>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct IrLoopCheck {
    pub id: u32,
    pub cond: IrExpr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct IrDecreases {
    pub id_ge: u32,
    pub id_lt: u32,
    pub measure: IrExpr,
    pub prev_local: u32,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct IrLoopContracts {
    pub invariants: Vec<IrLoopCheck>,
    pub decreases: Option<IrDecreases>,
}

#[derive(Clone, Debug, Default)]
pub struct IrFunctionContracts {
    pub result_local: Option<u32>,
    pub err_local: Option<u32>,
    pub ensures: Vec<IrPostCheck>,
    pub ensures_err: Vec<IrPostCheck>,
    pub return_refinements: Vec<IrPostCheck>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IrLinkage {
    Normal,
    Extern {
        library: Option<String>,
        symbol: String,
    },
    Export {
        symbol: String,
    },
}

impl IrLinkage {
    pub fn is_extern(&self) -> bool {
        matches!(self, IrLinkage::Extern { .. })
    }
    pub fn is_export(&self) -> bool {
        matches!(self, IrLinkage::Export { .. })
    }
    pub fn symbol(&self) -> Option<&str> {
        match self {
            IrLinkage::Normal => None,
            IrLinkage::Extern { symbol, .. } | IrLinkage::Export { symbol } => Some(symbol),
        }
    }
}

#[derive(Clone, Debug)]
pub struct IrFunction {
    pub def_id: u32,
    pub module: usize,
    pub name: String,
    pub c_name: String,
    pub params: Vec<IrParam>,
    pub ret: IrType,
    pub body: Option<IrBlock>,
    pub span: Span,
    pub signature_span: Span,
    pub is_entry: bool,
    pub is_thread: bool,
    pub linkage: IrLinkage,
    pub fn_node: u32,
    pub stack_base: u32,
    pub stack_count: u32,
    pub temp_stack: u32,
    pub ret_stack_param: bool,
    pub nrvo_local: Option<u32>,
    pub contracts: IrFunctionContracts,
    /// Mutable globals transitively referenced by this `thread fn` (for
    /// per-worker snapshot/deep-copy on spawn).
    pub used_globals: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct IrBlock {
    pub stmts: Vec<IrStmt>,
    pub tail: Option<Box<IrExpr>>,
    pub span: Span,
    /// Static stacks whose locals are declared directly in this block; the
    /// backend saves/restores their watermark around the block.
    pub scope_stacks: Vec<u32>,
}

#[derive(Clone, Debug)]
pub enum IrStmt {
    Let { local: u32, init: Option<IrExpr>, span: Span },
    Assign { local: u32, op: AssignOp, rhs: IrExpr, span: Span },
    Expr { expr: IrExpr, span: Span },
    Return { expr: Option<IrExpr>, span: Span },
    While { cond: IrExpr, body: IrBlock, contracts: IrLoopContracts, span: Span },
    ForRange { local: u32, start: IrExpr, end: IrExpr, inclusive: bool, body: IrBlock, contracts: IrLoopContracts, span: Span },
    ForEach {
        local: Option<u32>,
        index_local: Option<u32>,
        iter: IrExpr,
        body: IrBlock,
        by_ref: bool,
        contracts: IrLoopContracts,
        span: Span,
    },
    Loop { body: IrBlock, span: Span },
    AssignPlace { place: IrPlace, op: AssignOp, rhs: IrExpr, saved_value: Option<u32>, span: Span },
    Break { span: Span },
    Continue { span: Span },
    Defer { id: u32, body: IrBlock, span: Span },
    Guard { pat: IrPattern, scrut: IrExpr, else_block: IrBlock, span: Span },
    GuardCond { cond: IrExpr, else_block: Option<IrBlock>, span: Span },
    WhileLet { pat: IrPattern, scrut: IrExpr, body: IrBlock, contracts: IrLoopContracts, span: Span },
    /// A contract/refinement runtime check site (`id` indexes `IrProgram::contracts`).
    ContractCheck { id: u32, cond: IrExpr, span: Span },
    /// An `old(...)` snapshot local initialization (skipped outside `full`).
    ContractSnapshot { local: u32, init: IrExpr, span: Span },
    /// Statement-level `assert`, always active (C14).
    Assert { id: u32, cond: IrExpr, span: Span },
}

impl IrStmt {
    pub fn span(&self) -> Span {
        match self {
            IrStmt::Let { span, .. }
            | IrStmt::Assign { span, .. }
            | IrStmt::Expr { span, .. }
            | IrStmt::Return { span, .. }
            | IrStmt::While { span, .. }
            | IrStmt::ForRange { span, .. }
            | IrStmt::ForEach { span, .. }
            | IrStmt::Loop { span, .. }
            | IrStmt::AssignPlace { span, .. }
            | IrStmt::Break { span }
            | IrStmt::Continue { span }
            | IrStmt::Defer { span, .. }
            | IrStmt::Guard { span, .. }
            | IrStmt::GuardCond { span, .. }
            | IrStmt::WhileLet { span, .. }
            | IrStmt::ContractCheck { span, .. }
            | IrStmt::ContractSnapshot { span, .. }
            | IrStmt::Assert { span, .. } => *span,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastMode {
    /// `as`: checked in debug, wrapping in release.
    As,
    /// `to[T](x)`: always checked.
    AlwaysChecked,
    /// `wrap[T](x)` and `as! T`: always wrapping.
    AlwaysWrap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueOpKind {
    Put,
    Get,
    Poll,
    GetTimeout,
    Limit,
    Len,
    Sender,
    Receiver,
    Split,
    Close,
}

#[derive(Clone, Debug)]
pub struct IrExpr {
    pub kind: IrExprKind,
    pub ty: IrType,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum IrExprKind {
    Error,
    Int(u64),
    Float(f64),
    Bool(bool),
    Char(u32),
    Str(usize),
    Local(u32),
    /// Move-out wrapper for `Sender`/`Receiver` endpoint locals. Evaluates the
    /// inner expression into a temporary, invalidates the source local, and
    /// (inside a `thread fn` parameter) retains the runtime handle before
    /// transferring ownership so worker cleanup cannot double-release it.
    Move(Box<IrExpr>),
    Unary { op: UnaryOp, expr: Box<IrExpr> },
    Binary { op: BinOp, lhs: Box<IrExpr>, rhs: Box<IrExpr> },
    /// Type-level/contract `min(a, b)` / `max(a, b)` intrinsic.
    MinMax { is_max: bool, lhs: Box<IrExpr>, rhs: Box<IrExpr> },
    Cast { expr: Box<IrExpr>, from: IrType, to: IrType, mode: CastMode },
    Call { def_id: u32, args: Vec<IrExpr>, dst_stack: Option<u32> },
    Builtin { kind: BuiltinKind, args: Vec<IrExpr>, stack: u32 },
    If { cond: Box<IrExpr>, then_block: IrBlock, else_branch: Option<Box<IrExpr>> },
    Block(IrBlock),
    Zero,
    AggregateLit { agg: u32, fields: Vec<IrExpr> },
    EnumLit { agg: u32, variant: u32, fields: Vec<IrExpr> },
    PlaceRead(IrPlace),
    Field { base: Box<IrExpr>, offset: u64 },
    Match { scrut: Box<IrExpr>, arms: Vec<IrArm> },
    ArrayLit { agg: u32, elems: Vec<IrExpr> },
    ArrayRepeat { agg: u32, value: Box<IrExpr>, count: u64 },
    Len { base: Box<IrExpr> },
    Index { base: Box<IrExpr>, index: Box<IrExpr>, checked: bool },
    SliceExpr {
        base: Box<IrExpr>,
        lo: Option<Box<IrExpr>>,
        hi: Option<Box<IrExpr>>,
        inclusive: bool,
    },
    /// Implicit array/bounded/slice coercion into a slice type.
    SliceFrom { base: Box<IrExpr> },
    /// Explicit deep copy (`copy(x)`), allocated on `stack`.
    Copy { expr: Box<IrExpr>, stack: u32 },
    /// `&place` / `&const place`.
    AddrOfPlace(IrPlace),
    /// `&const expr` where expr is an rvalue temporary.
    AddrOfExpr { expr: Box<IrExpr> },
    /// `*r` dereference read.
    Deref { expr: Box<IrExpr> },
    /// Runtime-sized array literal directly on a data stack.
    DynArrayLit { agg: u32, elems: Vec<IrExpr>, stack: u32 },
    DynArrayRepeat { agg: u32, value: Box<IrExpr>, count: u64, stack: u32 },
    ArrayPush { base: Box<IrExpr>, value: Box<IrExpr> },
    ArrayAppend { base: Box<IrExpr>, value: Box<IrExpr> },
    ArrayPop { base: Box<IrExpr> },
    ArrayPopN { base: Box<IrExpr>, n: Box<IrExpr> },
    ArrayTruncate { base: Box<IrExpr>, len: Box<IrExpr> },
    ArrayClear { base: Box<IrExpr> },
    ArrayReserve { base: Box<IrExpr>, cap: Box<IrExpr> },
    ArrayCapacity { base: Box<IrExpr> },
    ArrayIsEmpty { base: Box<IrExpr> },
    ArrayIndexOf { base: Box<IrExpr>, value: Box<IrExpr> },
    /// `Pool.[T].new()` allocated on `stack`.
    PoolNew { agg: u32, elem_size: u64, stack: u32 },
    PoolAlloc { pool: Box<IrExpr>, value: Box<IrExpr>, elem_size: u64 },
    PoolGet { pool: Box<IrExpr>, handle: Box<IrExpr>, elem_size: u64 },
    PoolValid { pool: Box<IrExpr>, handle: Box<IrExpr>, elem_size: u64 },
    PoolFree { pool: Box<IrExpr>, handle: Box<IrExpr>, elem_size: u64 },
    PoolTryFree { pool: Box<IrExpr>, handle: Box<IrExpr>, elem_size: u64 },
    PoolClear { pool: Box<IrExpr>, elem_size: u64 },
    Sizeof(u64),
    Some { agg: u32, value: Box<IrExpr> },
    Null { agg: u32 },
    Ok { agg: u32, value: Box<IrExpr> },
    Err { agg: u32, value: Box<IrExpr> },
    Try { expr: Box<IrExpr> },
    Bang { expr: Box<IrExpr> },
    Coalesce { lhs: Box<IrExpr>, rhs: Box<IrExpr> },
    Bail { target_id: u32, expr: Box<IrExpr> },
    JumpReturn { expr: Option<Box<IrExpr>> },
    JumpBreak,
    JumpContinue,
    /// Bounded `forall`/`exists` over an integer range (general contracts only).
    Quant {
        is_forall: bool,
        var: u32,
        lo: Box<IrExpr>,
        hi: Box<IrExpr>,
        hi_inclusive: bool,
        body: Box<IrExpr>,
    },
    Global { def_id: u32 },
    QueueNew { q: u32, bounded: Option<Box<IrExpr>>, split: bool },
    QueueOp { base: Box<IrExpr>, op: QueueOpKind, arg: Option<Box<IrExpr>>, elem: IrType, stack: u32 },
    Spawn { def_id: u32, contained: bool, args: Vec<IrExpr> },
    ThreadWait { base: Box<IrExpr>, msg: Option<Box<IrExpr>> },
}

#[derive(Clone, Debug)]
pub struct IrProgram {
    pub functions: Vec<IrFunction>,
    pub strings: Vec<Vec<u8>>,
    pub locals: Vec<IrLocal>,
    pub aggregates: Vec<IrAgg>,
    pub refs: Vec<IrRef>,
    pub queue_types: Vec<IrQueue>,
    pub globals: Vec<IrGlobal>,
    pub n_stacks: usize,
    pub contracts: Vec<IrContract>,
}

impl IrProgram {
    pub fn entry(&self) -> Option<&IrFunction> {
        self.functions.iter().find(|f| f.is_entry)
    }
    pub fn function_by_def(&self, def_id: u32) -> Option<&IrFunction> {
        self.functions.iter().find(|f| f.def_id == def_id)
    }
    pub fn has_exports(&self) -> bool {
        self.functions.iter().any(|f| f.linkage.is_export())
    }
    pub fn link_libraries(&self) -> Vec<String> {
        let mut out = Vec::new();
        for f in &self.functions {
            if let IrLinkage::Extern { library: Some(lib), .. } = &f.linkage {
                let lib = lib.trim();
                if !lib.is_empty() && !out.iter().any(|x: &String| x == lib) {
                    out.push(lib.to_string());
                }
            }
        }
        out
    }
}

pub fn dump_ir(prog: &IrProgram) -> String {
    let mut out = String::new();
    out.push_str("IrProgram\n");
    if !prog.contracts.is_empty() {
        for (i, c) in prog.contracts.iter().enumerate() {
            out.push_str(&format!(
                "  contract#{} fn={} kind={:?} gate={:?} expr={}\n",
                i, c.fn_name, c.kind, c.gate, c.expr
            ));
        }
    }
    for f in &prog.functions {
        let tag = match &f.linkage {
            IrLinkage::Normal => String::new(),
            IrLinkage::Extern { symbol, library } => format!(
                " ; extern {}{}",
                symbol,
                library.as_ref().map(|l| format!(" (lib {})", l)).unwrap_or_default()
            ),
            IrLinkage::Export { symbol } => format!(" ; export {}", symbol),
        };
        out.push_str(&format!(
            "  fn {} [{}]({}) -> {:?}{}{}\n",
            f.c_name,
            f.name,
            f.params
                .iter()
                .map(|p| format!("l{}:{:?}", p.local, p.ty))
                .collect::<Vec<_>>()
                .join(", "),
            f.ret,
            if f.is_entry { " ; entry" } else { "" },
            tag
        ));
        if let Some(b) = &f.body {
            dump_block(b, 2, &mut out);
        }
    }
    out
}

fn ind(n: usize, out: &mut String) {
    for _ in 0..n {
        out.push_str("  ");
    }
}

fn dump_block(b: &IrBlock, depth: usize, out: &mut String) {
    for s in &b.stmts {
        dump_stmt(s, depth, out);
    }
    if let Some(t) = &b.tail {
        ind(depth, out);
        out.push_str("tail ");
        out.push_str(&dump_expr_inline(t));
        out.push('\n');
    }
}

fn dump_stmt(s: &IrStmt, depth: usize, out: &mut String) {
    ind(depth, out);
    match s {
        IrStmt::Let { local, init, .. } => {
            out.push_str(&format!("let l{}", local));
            if let Some(i) = init {
                out.push_str(" = ");
                out.push_str(&dump_expr_inline(i));
            }
            out.push('\n');
        }
        IrStmt::Assign { local, op, rhs, .. } => {
            out.push_str(&format!("l{} {:?}= {}\n", local, op, dump_expr_inline(rhs)));
        }
        IrStmt::Expr { expr, .. } => {
            out.push_str(&format!("expr {}\n", dump_expr_inline(expr)));
        }
        IrStmt::Return { expr, .. } => {
            out.push_str("return");
            if let Some(e) = expr {
                out.push(' ');
                out.push_str(&dump_expr_inline(e));
            }
            out.push('\n');
        }
        IrStmt::While { cond, body, .. } => {
            out.push_str(&format!("while {} {{\n", dump_expr_inline(cond)));
            dump_block(body, depth + 1, out);
            ind(depth, out);
            out.push_str("}\n");
        }
        IrStmt::ForRange { local, start, end, inclusive, body, .. } => {
            out.push_str(&format!(
                "for l{} in {}..{}{} {{\n",
                local,
                dump_expr_inline(start),
                if *inclusive { "=" } else { "" },
                dump_expr_inline(end)
            ));
            dump_block(body, depth + 1, out);
            ind(depth, out);
            out.push_str("}\n");
        }
        IrStmt::ForEach { local, index_local, iter, body, .. } => {
            out.push_str("foreach");
            if let Some(l) = local { out.push_str(&format!(" l{}", l)); }
            if let Some(l) = index_local { out.push_str(&format!(" idx l{}", l)); }
            out.push_str(&format!(" in {} {{\n", dump_expr_inline(iter)));
            dump_block(body, depth + 1, out);
            ind(depth, out);
            out.push_str("}\n");
        }
        IrStmt::Loop { body, .. } => {
            out.push_str("loop {\n");
            dump_block(body, depth + 1, out);
            ind(depth, out);
            out.push_str("}\n");
        }
        IrStmt::Break { .. } => out.push_str("break\n"),
        IrStmt::Continue { .. } => out.push_str("continue\n"),
        IrStmt::AssignPlace { place, op, rhs, .. } => {
            out.push_str(&format!("place {:?} {:?}= {}\n", place, op, dump_expr_inline(rhs)));
        }
        IrStmt::Defer { id, body, .. } => {
            out.push_str(&format!("defer #{id} {{\n"));
            dump_block(body, depth + 1, out);
            ind(depth, out);
            out.push_str("}\n");
        }
        IrStmt::Guard { pat, scrut, else_block, .. } => {
            out.push_str(&format!("guard {:?} = {} else {{\n", pat, dump_expr_inline(scrut)));
            dump_block(else_block, depth + 1, out);
            ind(depth, out);
            out.push_str("}\n");
        }
        IrStmt::GuardCond { cond, else_block, .. } => {
            out.push_str(&format!("guard {} else {{\n", dump_expr_inline(cond)));
            if let Some(b) = else_block {
                dump_block(b, depth + 1, out);
            }
            ind(depth, out);
            out.push_str("}\n");
        }
        IrStmt::WhileLet { pat, scrut, body, .. } => {
            out.push_str(&format!("while let {:?} = {} {{\n", pat, dump_expr_inline(scrut)));
            dump_block(body, depth + 1, out);
            ind(depth, out);
            out.push_str("}\n");
        }
        IrStmt::ContractCheck { id, cond, .. } => {
            out.push_str(&format!("contract#{} {}\n", id, dump_expr_inline(cond)));
        }
        IrStmt::ContractSnapshot { local, init, .. } => {
            out.push_str(&format!("snapshot l{} = {}\n", local, dump_expr_inline(init)));
        }
        IrStmt::Assert { id, cond, .. } => {
            out.push_str(&format!("assert#{} {}\n", id, dump_expr_inline(cond)));
        }
    }
}

fn dump_expr_inline(e: &IrExpr) -> String {
    match &e.kind {
        IrExprKind::Error => "<error>".to_string(),
        IrExprKind::Int(v) => format!("{}:{}", v, ty_tag(e.ty)),
        IrExprKind::Float(v) => format!("{}f", v),
        IrExprKind::Bool(v) => v.to_string(),
        IrExprKind::Char(c) => format!("'{}'", char::from_u32(*c).unwrap_or('?')),
        IrExprKind::Str(id) => format!("str#{}", id),
        IrExprKind::Local(l) => format!("l{}", l),
        IrExprKind::Move(inner) => format!("move({})", dump_expr_inline(inner)),
        IrExprKind::Unary { op, expr } => format!("({:?} {})", op, dump_expr_inline(expr)),
        IrExprKind::Binary { op, lhs, rhs } => format!(
            "({} {} {})",
            dump_expr_inline(lhs),
            op.symbol(),
            dump_expr_inline(rhs)
        ),
        IrExprKind::MinMax { is_max, lhs, rhs } => format!(
            "{}({}, {})",
            if *is_max { "max" } else { "min" },
            dump_expr_inline(lhs),
            dump_expr_inline(rhs)
        ),
        IrExprKind::Cast { expr, to, mode, .. } => format!(
            "(cast{:?} {} -> {:?})",
            mode,
            dump_expr_inline(expr),
            to
        ),
        IrExprKind::Call { def_id, args, .. } => format!(
            "call#{}[{}]",
            def_id,
            args.iter().map(dump_expr_inline).collect::<Vec<_>>().join(", ")
        ),
        IrExprKind::Builtin { kind, args, .. } => format!(
            "{}[{}]",
            kind.name(),
            args.iter().map(dump_expr_inline).collect::<Vec<_>>().join(", ")
        ),
        IrExprKind::If { cond, then_block, else_branch } => format!(
            "if {} {{...{}...}}{}",
            dump_expr_inline(cond),
            then_block.tail.as_ref().map(|t| dump_expr_inline(t)).unwrap_or_default(),
            else_branch
                .as_ref()
                .map(|e| format!(" else {}", dump_expr_inline(e)))
                .unwrap_or_default()
        ),
        IrExprKind::Block(b) => format!(
            "{{...{}...}}",
            b.tail.as_ref().map(|t| dump_expr_inline(t)).unwrap_or_default()
        ),
        IrExprKind::Zero => "<zero>".to_string(),
        IrExprKind::AggregateLit { agg, fields } => format!(
            "agg#{}[{}]",
            agg,
            fields.iter().map(dump_expr_inline).collect::<Vec<_>>().join(", ")
        ),
        IrExprKind::EnumLit { agg, variant, fields } => format!(
            "enum#{}#{}({})",
            agg,
            variant,
            fields.iter().map(dump_expr_inline).collect::<Vec<_>>().join(", ")
        ),
        IrExprKind::PlaceRead(p) => format!("place({:?})", p),
        IrExprKind::Field { base, offset } => format!("field@{} {}", offset, dump_expr_inline(base)),
        IrExprKind::Match { scrut, arms } => format!("match {} [{} arms]", dump_expr_inline(scrut), arms.len()),
        IrExprKind::ArrayLit { agg, elems } => format!(
            "array#{}[{}]",
            agg,
            elems.iter().map(dump_expr_inline).collect::<Vec<_>>().join(", ")
        ),
        IrExprKind::ArrayRepeat { agg, value, count } => {
            format!("array#{}[{}; {}]", agg, dump_expr_inline(value), count)
        }
        IrExprKind::Len { base } => format!("len({})", dump_expr_inline(base)),
        IrExprKind::Index { base, index, checked } => format!(
            "index{}[{}][{}]",
            if *checked { "" } else { "_nocheck" },
            dump_expr_inline(base),
            dump_expr_inline(index)
        ),
        IrExprKind::SliceExpr { base, lo, hi, inclusive } => format!(
            "slice{}{}[{}]{}[{}]",
            if *inclusive { "=" } else { "" },
            lo.as_ref().map(|e| dump_expr_inline(e)).unwrap_or_default(),
            dump_expr_inline(base),
            hi.as_ref().map(|e| dump_expr_inline(e)).unwrap_or_default(),
            if *inclusive { "=" } else { "" }
        ),
        IrExprKind::SliceFrom { base } => format!("slicefrom({})", dump_expr_inline(base)),
        IrExprKind::Copy { expr, .. } => format!("copy({})", dump_expr_inline(expr)),
        IrExprKind::AddrOfPlace(_) => "addr(place)".to_string(),
        IrExprKind::AddrOfExpr { expr } => format!("addr({})", dump_expr_inline(expr)),
        IrExprKind::Deref { expr } => format!("*({})", dump_expr_inline(expr)),
        IrExprKind::DynArrayLit { agg, elems, stack } => format!(
            "dynarray#{}[{}]@s{}",
            agg,
            elems.iter().map(dump_expr_inline).collect::<Vec<_>>().join(", "),
            stack
        ),
        IrExprKind::DynArrayRepeat { agg, value, count, stack } => format!(
            "dynarray#{}[{}; {}]@s{}",
            agg, dump_expr_inline(value), count, stack
        ),
        IrExprKind::ArrayPush { base, value } => format!("push({}, {})", dump_expr_inline(base), dump_expr_inline(value)),
        IrExprKind::ArrayAppend { base, value } => format!("append({}, {})", dump_expr_inline(base), dump_expr_inline(value)),
        IrExprKind::ArrayPop { base } => format!("pop({})", dump_expr_inline(base)),
        IrExprKind::ArrayPopN { base, n } => format!("pop_n({}, {})", dump_expr_inline(base), dump_expr_inline(n)),
        IrExprKind::ArrayTruncate { base, len } => format!("truncate({}, {})", dump_expr_inline(base), dump_expr_inline(len)),
        IrExprKind::ArrayClear { base } => format!("clear({})", dump_expr_inline(base)),
        IrExprKind::ArrayReserve { base, cap } => format!("reserve({}, {})", dump_expr_inline(base), dump_expr_inline(cap)),
        IrExprKind::ArrayCapacity { base } => format!("capacity({})", dump_expr_inline(base)),
        IrExprKind::ArrayIsEmpty { base } => format!("is_empty({})", dump_expr_inline(base)),
        IrExprKind::ArrayIndexOf { base, value } => format!("index_of({}, {})", dump_expr_inline(base), dump_expr_inline(value)),
        IrExprKind::PoolNew { agg, elem_size, stack } => format!("pool_new#{}[{}]@s{}", agg, elem_size, stack),
        IrExprKind::PoolAlloc { pool, value, .. } => format!("pool_alloc({}, {})", dump_expr_inline(pool), dump_expr_inline(value)),
        IrExprKind::PoolGet { pool, handle, .. } => format!("pool_get({}, {})", dump_expr_inline(pool), dump_expr_inline(handle)),
        IrExprKind::PoolValid { pool, handle, .. } => format!("pool_valid({}, {})", dump_expr_inline(pool), dump_expr_inline(handle)),
        IrExprKind::PoolFree { pool, handle, .. } => format!("pool_free({}, {})", dump_expr_inline(pool), dump_expr_inline(handle)),
        IrExprKind::PoolTryFree { pool, handle, .. } => format!("pool_try_free({}, {})", dump_expr_inline(pool), dump_expr_inline(handle)),
        IrExprKind::PoolClear { pool, .. } => format!("pool_clear({})", dump_expr_inline(pool)),
        IrExprKind::Sizeof(n) => format!("sizeof={}", n),
        IrExprKind::Some { agg, value } => format!("some#{}[{}]", agg, dump_expr_inline(value)),
        IrExprKind::Null { agg } => format!("null#{}", agg),
        IrExprKind::Ok { agg, value } => format!("ok#{}[{}]", agg, dump_expr_inline(value)),
        IrExprKind::Err { agg, value } => format!("err#{}[{}]", agg, dump_expr_inline(value)),
        IrExprKind::Try { expr } => format!("try({})", dump_expr_inline(expr)),
        IrExprKind::Bang { expr } => format!("bang({})", dump_expr_inline(expr)),
        IrExprKind::Coalesce { lhs, rhs } => format!("coalesce({}, {})", dump_expr_inline(lhs), dump_expr_inline(rhs)),
        IrExprKind::Bail { target_id, expr } => format!("bail#{} to#{}", dump_expr_inline(expr), target_id),
        IrExprKind::JumpReturn { expr } => format!("jump_return({})", expr.as_ref().map(|e| dump_expr_inline(e)).unwrap_or_default()),
        IrExprKind::JumpBreak => "jump_break".to_string(),
        IrExprKind::JumpContinue => "jump_continue".to_string(),
        IrExprKind::Quant { is_forall, var, lo, hi, hi_inclusive, body } => format!(
            "{} l{} in {}..{}{}: {}",
            if *is_forall { "forall" } else { "exists" },
            var,
            dump_expr_inline(lo),
            dump_expr_inline(hi),
            if *hi_inclusive { "=" } else { "" },
            dump_expr_inline(body)
        ),
        IrExprKind::Global { def_id } => format!("global#{}", def_id),
        IrExprKind::QueueNew { q, bounded, split } => format!(
            "qnew#{} {}split{}",
            q,
            if bounded.is_some() { "bounded " } else { "" },
            if *split { " true" } else { " false" }
        ),
        IrExprKind::QueueOp { base, op, arg, .. } => format!(
            "qop.{:?}({}{})",
            op,
            dump_expr_inline(base),
            arg.as_ref().map(|a| format!(", {}", dump_expr_inline(a))).unwrap_or_default()
        ),
        IrExprKind::Spawn { def_id, contained, args } => format!(
            "{}#{}[{}]",
            if *contained { "spawn_contained" } else { "spawn" },
            def_id,
            args.iter().map(dump_expr_inline).collect::<Vec<_>>().join(", ")
        ),
        IrExprKind::ThreadWait { base, msg } => format!(
            "thread_wait({}{})",
            dump_expr_inline(base),
            msg.as_ref().map(|m| format!(", {}", dump_expr_inline(m))).unwrap_or_default()
        ),
    }
}

fn ty_tag(t: IrType) -> &'static str {
    match t {
        IrType::Unit => "unit",
        IrType::Bool => "bool",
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
        IrType::CPtr => "c_ptr",
        IrType::SliceU8 => "slice_u8",
        IrType::Never => "never",
        IrType::Agg(n) => return Box::leak(format!("agg{}", n).into_boxed_str()),
        IrType::Ref(n) => return Box::leak(format!("ref{}", n).into_boxed_str()),
        IrType::Queue(n) => return Box::leak(format!("queue{}", n).into_boxed_str()),
        IrType::Sender(n) => return Box::leak(format!("sender{}", n).into_boxed_str()),
        IrType::Receiver(n) => return Box::leak(format!("receiver{}", n).into_boxed_str()),
        IrType::Thread => "thread",
    }
}

struct Lower<'a> {
    checked: &'a CheckedProgram,
    diags: Vec<Diagnostic>,
    strings: Vec<Vec<u8>>,
    locals: Vec<IrLocal>,
    aggregates: Vec<IrAgg>,
    agg_keys: HashMap<AggKey, u32>,
    refs: Vec<IrRef>,
    ref_keys: HashMap<(IrType, bool), u32>,
    queue_types: Vec<IrQueue>,
    queue_keys: HashMap<IrType, u32>,
    globals: Vec<IrGlobal>,
    building: HashSet<AggKey>,
    failed: bool,
    current_fn_node: u32,
    in_refinement: bool,
    current_ret_ty: Option<Ty>,
    added_locals: HashSet<u32>,
    next_synthetic_local: u32,
    bce_loops: Vec<BceLoop>,
    plan: levy_analysis::StackPlan,
    current_temp_stack: u32,
    dest_stack: Option<u32>,
    current_nrvo_local: Option<u32>,
    scope_stack_stack: Vec<Vec<u32>>,
    current_fn_has_ret_stack: bool,
    next_defer_id: u32,
    current_fn_name: String,
    contracts: Vec<IrContract>,
    current_contracts: IrFunctionContracts,
    cur_result_local: Option<u32>,
    cur_err_local: Option<u32>,
    old_map: HashMap<levy_ast::NodeId, u32>,
    local_remap: HashMap<levy_sema::types::LocalId, u32>,
}

pub const RET_DST_STACK: u32 = u32::MAX;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum AggKey {
    Struct(u32, String),
    Tuple(Vec<IrType>),
    Enum(u32, bool, String),
    Array(IrType, u64),
    Bounded(IrType, u64),
    Slice(IrType, bool),
    DynArray(IrType, DynSeqKind),
    Optional(IrType),
    ErrorUnion(IrType, IrType),
    Handle,
    Pool(IrType),
}

#[derive(Clone, Debug)]
struct BceLoop {
    local: u32,
    start_const: Option<u64>,
    end: BceEnd,
    inclusive: bool,
}

#[derive(Clone, Debug)]
enum BceEnd {
    Const(u64),
    LenOfLocal(u32),
    Unknown,
}

pub fn lower(checked: &CheckedProgram) -> (IrProgram, Vec<Diagnostic>) {
    let plan = levy_analysis::build_stack_plan(checked);
    let mut l = Lower {
        checked,
        diags: Vec::new(),
        strings: Vec::new(),
        locals: Vec::new(),
        aggregates: Vec::new(),
        agg_keys: HashMap::new(),
        refs: Vec::new(),
        ref_keys: HashMap::new(),
        queue_types: Vec::new(),
        queue_keys: HashMap::new(),
        globals: Vec::new(),
        building: HashSet::new(),
        failed: false,
        current_fn_node: u32::MAX,
        in_refinement: false,
        current_ret_ty: None,
        added_locals: HashSet::new(),
        next_synthetic_local: checked.locals.len() as u32,
        bce_loops: Vec::new(),
        plan,
        current_temp_stack: 0,
        dest_stack: None,
        current_nrvo_local: None,
        scope_stack_stack: Vec::new(),
        current_fn_has_ret_stack: false,
        next_defer_id: 0,
        current_fn_name: String::new(),
        contracts: Vec::new(),
        current_contracts: IrFunctionContracts::default(),
        cur_result_local: None,
        cur_err_local: None,
        old_map: HashMap::new(),
        local_remap: HashMap::new(),
    };
    l.check_value_cycles();
    if !l.diags.is_empty() {
        return (
            IrProgram {
                functions: Vec::new(),
                strings: Vec::new(),
                locals: Vec::new(),
                aggregates: Vec::new(),
                refs: Vec::new(),
                queue_types: Vec::new(),
                globals: Vec::new(),
                n_stacks: 1,
                contracts: Vec::new(),
            },
            l.diags,
        );
    }
    // Lower globals (initializers run once in the main context).
    let mut functions = Vec::new();
    let defs = checked.defs.len();
    for i in checked.loaded.global_indices(&checked.defs) {
        let def = checked.def(levy_sema::types::DefId(i as u32)).clone();
        let DefKind::Global(info) = def.kind else { continue };
        let Some(ty) = info.ty.clone() else { continue };
        l.current_fn_node = def.node.0;
        l.current_fn_name = "levy_init".to_string();
        l.current_temp_stack = 0;
        l.current_ret_ty = None;
        l.dest_stack = None;
        l.failed = false;
        let span = info.span;
        let Some(ity) = l.ir_type(&ty, span) else { l.failed = false; continue; };
        let init = match info.init {
            Some(n) => {
                let r = l.lower_expr_as(def.module, n, &ty).and_then(|value| {
                    l.wrap_refined_value(def.module, value, &ty, &info.name, span)
                });
                l.failed = false;
                r
            }
            None => None,
        };
        let c_field = format!("f_{}_{}", i, sanitize(&info.name));
        l.globals.push(IrGlobal {
            def_id: i as u32,
            module: def.module,
            name: info.name.clone(),
            c_field,
            ty: ity,
            mutable: info.kind == levy_ast::BindingKind::Var,
            init,
        });
    }
    for i in 0..defs {
        let def = checked.def(levy_sema::types::DefId(i as u32)).clone();
        let DefKind::Fn(fn_info) = def.kind else { continue };
        if !def.generics.is_empty() {
            continue;
        }
        if fn_info.body.is_none() && !fn_info.linkage.is_extern() {
            continue;
        }
        if fn_info.purity == Purity::Spec {
            // `spec fn` never gets a standalone symbol; bodies are inlined into
            // contract checks at check sites (M11 §12.3).
            continue;
        }
        if let Some(func) = l.lower_fn(i as u32, def.module, def.node, &fn_info) {
            functions.push(func);
        }
        l.failed = false;
    }
    (
        IrProgram {
            functions,
            strings: l.strings,
            locals: l.locals,
            aggregates: l.aggregates,
            refs: l.refs,
            queue_types: l.queue_types,
            globals: l.globals,
            n_stacks: l.plan.n_stacks as usize,
            contracts: l.contracts,
        },
        l.diags,
    )
}

impl<'a> Lower<'a> {
    fn check_value_cycles(&mut self) {
        let total = self.checked.defs.len();
        let mut done: Vec<u32> = Vec::new();
        for i in 0..total {
            let id = levy_sema::types::DefId(i as u32);
            let def = self.checked.def(id).clone();
            match def.kind {
                DefKind::Struct(_) | DefKind::Enum(_) => {
                    let mut stack: Vec<(u32, String, Span)> = Vec::new();
                    if self.cycle_dfs(id, &mut done, &mut stack) {
                        // Diagnostic is pushed at the cycle entry point.
                    }
                }
                _ => {}
            }
        }
    }

    fn type_edges(&self, ty: &Ty, out: &mut Vec<levy_sema::types::DefId>) {
        match ty.strip_refined() {
            Ty::Struct { def: id, .. } | Ty::Enum { def: id, .. } => out.push(*id),
            Ty::Tuple(elems) => {
                for e in elems {
                    self.type_edges(e, out);
                }
            }
            Ty::Array { elem, .. } => self.type_edges(elem, out),
            Ty::ArraySeq { elem, kind: levy_sema::types::SeqKindTy::Bounded(Some(_)) } => {
                self.type_edges(elem, out)
            }
            Ty::Optional(inner) => self.type_edges(inner, out),
            Ty::ErrorUnion(ok, err) => {
                self.type_edges(ok, out);
                self.type_edges(err, out);
            }
            // Handles are flat index tokens and pool storage is out-of-line on
            // a data stack, so neither contributes a recursive inline edge.
            Ty::Handle(_) | Ty::Pool(_) | Ty::Queue(_) => {}
            _ => {}
        }
    }

    fn def_edges(&self, id: levy_sema::types::DefId, out: &mut Vec<levy_sema::types::DefId>) {
        let def = self.checked.def(id).clone();
        match def.kind {
            DefKind::Struct(info) => {
                for f in &info.fields {
                    self.type_edges(&f.ty, out);
                }
            }
            DefKind::Enum(info) => {
                for v in &info.variants {
                    match &v.kind {
                        levy_sema::types::VariantKindInfo::Unit => {}
                        levy_sema::types::VariantKindInfo::Tuple(ts) => {
                            for t in ts {
                                self.type_edges(t, out);
                            }
                        }
                        levy_sema::types::VariantKindInfo::Struct(fs) => {
                            for f in fs {
                                self.type_edges(&f.ty, out);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn cycle_dfs(
        &mut self,
        id: levy_sema::types::DefId,
        done: &mut Vec<u32>,
        stack: &mut Vec<(u32, String, Span)>,
    ) -> bool {
        if done.contains(&id.0) {
            return false;
        }
        if let Some(pos) = stack.iter().position(|(x, _, _)| *x == id.0) {
            let (_, name, span) = stack[pos].clone();
            let msg = format!("recursive type `{}` has infinite size", name);
            if !self.diags.iter().any(|d| d.message == msg) {
                self.diags.push(Diagnostic::error("E1001", msg, span));
            }
            return true;
        }
        let def = self.checked.def(id).clone();
        let (name, span) = match &def.kind {
            DefKind::Struct(info) => (info.name.clone(), info.span),
            DefKind::Enum(info) => (info.name.clone(), info.span),
            _ => return false,
        };
        stack.push((id.0, name, span));
        let mut edges = Vec::new();
        self.def_edges(id, &mut edges);
        let mut found = false;
        for e in edges {
            if self.cycle_dfs(e, done, stack) {
                found = true;
            }
        }
        stack.pop();
        done.push(id.0);
        found
    }

    fn not_impl(&mut self, milestone: &str, what: &str, span: Span) {
        self.failed = true;
        let msg = format!("not yet implemented (milestone {}): {}", milestone, what);
        if let Some(last) = self.diags.last() {
            if last.message == msg && last.span == span {
                return;
            }
        }
        self.diags.push(Diagnostic::error("E1009", msg, span));
    }

    fn recursive_type_error(&mut self, name: &str, span: Span) {
        self.failed = true;
        self.diags.push(Diagnostic::error(
            "E1001",
            format!("recursive type `{}` has infinite size", name),
            span,
        ));
    }

    fn unique_c_name(&self, base: &str, id_hint: u32) -> String {
        let candidate = format!("levy_{}", base);
        if !self.aggregates.iter().any(|a| a.c_name == candidate) {
            return candidate;
        }
        format!("levy_{}_{}", base, id_hint)
    }

    fn scalar_size_align(t: IrType) -> (u64, u64) {
        match t {
            IrType::Unit | IrType::Never => (0, 1),
            IrType::Bool | IrType::I8 | IrType::U8 => (1, 1),
            IrType::I16 | IrType::U16 => (2, 2),
            IrType::I32 | IrType::U32 | IrType::F32 => (4, 4),
            IrType::I64 | IrType::U64 | IrType::Isize | IrType::Usize | IrType::F64 => (8, 8),
            IrType::CPtr => (8, 8),
            IrType::SliceU8 => (16, 8),
            IrType::Ref(_) | IrType::Queue(_) | IrType::Sender(_) | IrType::Receiver(_) | IrType::Thread => (8, 8),
            IrType::Agg(_) => (0, 1),
        }
    }

    fn ir_size_align(&self, t: IrType) -> (u64, u64) {
        match t {
            IrType::Agg(i) => self
                .aggregates
                .get(i as usize)
                .map(|a| (a.size, a.align))
                .unwrap_or((0, 1)),
            _ => Self::scalar_size_align(t),
        }
    }

    fn align_up(v: u64, a: u64) -> u64 {
        if a <= 1 {
            v
        } else {
            (v + a - 1) / a * a
        }
    }

    /// C ABI size/alignment for an FFI boundary type. Fixed arrays have the
    /// alignment of their element type in C (unlike Levy's packed inline
    /// arrays); slices are `levy_slice` (16 bytes, 8-byte aligned).
    fn ffi_size_align(&self, t: IrType) -> (u64, u64) {
        match t {
            IrType::Agg(i) => match self.aggregates.get(i as usize) {
                Some(a) => match &a.kind {
                    IrAggKind::Array { elem, elem_size, len } => {
                        let (_, ea) = self.ffi_size_align(*elem);
                        (elem_size.saturating_mul(*len), ea.max(1))
                    }
                    IrAggKind::Slice { .. } => (16, 8),
                    IrAggKind::Struct { is_extern: true, .. } => (a.size, a.align.max(1)),
                    _ => (a.size, a.align.max(1)),
                },
                None => (0, 1),
            },
            _ => Self::scalar_size_align(t),
        }
    }

    fn layout_fields(&self, tys: &[(String, IrType)], is_extern: bool) -> (Vec<IrField>, u64, u64) {
        let mut fields = Vec::new();
        let mut offset = 0u64;
        let mut max_align = 1u64;
        for (name, ty) in tys {
            let (size, align) = if is_extern {
                self.ffi_size_align(*ty)
            } else {
                self.ir_size_align(*ty)
            };
            let aligned_align = if is_extern { align.max(1) } else { 1 };
            if is_extern {
                offset = Self::align_up(offset, aligned_align);
            }
            fields.push(IrField {
                name: name.clone(),
                ty: *ty,
                offset,
                size,
            });
            offset += size;
            if is_extern {
                max_align = max_align.max(aligned_align);
            }
        }
        if is_extern {
            offset = Self::align_up(offset, max_align);
        }
        let size = offset.max(1);
        (fields, size, if is_extern { max_align } else { 1 })
    }

    fn unsupported_type(&mut self, ty: &Ty, span: Span) {
        let name = self.checked.ty_string(ty);
        let ms = match ty.strip_refined() {
            Ty::Struct { .. } | Ty::Enum { .. } | Ty::Tuple(_) => "M6",
            Ty::ArraySeq { .. } => "M8",
            Ty::Array { .. } | Ty::Slice { .. } => "M7",
            Ty::Optional(_) | Ty::ErrorUnion(..) => "M9",
            Ty::Ref { .. } => "M8",
            Ty::Handle(_) | Ty::Pool(_) => "M13",
            _ => "M6",
        };
        self.not_impl(ms, &format!("values of type `{}` in generated code", name), span);
    }

    fn ir_type(&mut self, ty: &Ty, span: Span) -> Option<IrType> {
        if let Some(t) = map_ty(ty) {
            return Some(t);
        }
        match ty.strip_refined() {
            Ty::Struct { def, args } => self.intern_struct(*def, args, span),
            Ty::Enum { def, var_mode, args } => self.intern_enum(*def, *var_mode, args, span),
            Ty::Tuple(elems) => {
                let mut tys = Vec::new();
                for e in elems {
                    tys.push(self.ir_type(e, span)?);
                }
                self.intern_tuple(tys, span)
            }
            Ty::Array { elem, len } => {
                let et = self.ir_type(elem, span)?;
                let n = self.array_length(len, span)?;
                self.intern_array(et, n, span)
            }
            Ty::ArraySeq { elem, kind } => {
                let et = self.ir_type(elem, span)?;
                match kind {
                    levy_sema::types::SeqKindTy::Bounded(Some(cap)) => {
                        let capv = self.array_length(cap, span)?;
                        self.intern_bounded(et, capv, span)
                    }
                    levy_sema::types::SeqKindTy::Frozen => {
                        self.intern_dyn(et, DynSeqKind::Frozen, span)
                    }
                    levy_sema::types::SeqKindTy::Grow => {
                        self.intern_dyn(et, DynSeqKind::Grow, span)
                    }
                    levy_sema::types::SeqKindTy::GrowShrink => {
                        self.intern_dyn(et, DynSeqKind::GrowShrink, span)
                    }
                    levy_sema::types::SeqKindTy::Bounded(None) => {
                        self.intern_dyn(et, DynSeqKind::BoundedRuntime, span)
                    }
                }
            },
            Ty::Slice { is_const, inner } => {
                let et = self.ir_type(inner, span)?;
                self.intern_slice(et, *is_const, span)
            }
            Ty::Optional(inner) => {
                let it = self.ir_type(inner, span)?;
                self.intern_optional(it, span)
            }
            Ty::Handle(_) => Some(self.intern_handle(span)),
            Ty::Pool(inner) => {
                let et = self.ir_type(inner, span)?;
                Some(self.intern_pool(et, span))
            }
            Ty::ErrorUnion(ok, err) => {
                let o = self.ir_type(ok, span)?;
                let e = self.ir_type(err, span)?;
                self.intern_error_union(o, e, span)
            }
            Ty::Ref { is_const, inner } => {
                let it = self.ir_type(inner, span)?;
                Some(self.intern_ref(it, *is_const))
            }
            Ty::Queue(inner) => {
                let et = self.ir_type(inner, span)?;
                let (sz, _) = self.ir_size_align(et);
                let qid = self.intern_queue(et, sz);
                Some(IrType::Queue(qid))
            }
            Ty::Sender(inner) => {
                let et = self.ir_type(inner, span)?;
                let (sz, _) = self.ir_size_align(et);
                let qid = self.intern_queue(et, sz);
                Some(IrType::Sender(qid))
            }
            Ty::Receiver(inner) => {
                let et = self.ir_type(inner, span)?;
                let (sz, _) = self.ir_size_align(et);
                let qid = self.intern_queue(et, sz);
                Some(IrType::Receiver(qid))
            }
            Ty::Thread => Some(IrType::Thread),
            Ty::Error => None,
            other => {
                self.unsupported_type(other, span);
                None
            }
        }
    }

    fn intern_struct(&mut self, def_id: levy_sema::types::DefId, args: &[levy_sema::types::GenericArg], span: Span) -> Option<IrType> {
        let key = AggKey::Struct(def_id.0, format!("{:?}", args));
        if let Some(&id) = self.agg_keys.get(&key) {
            return Some(IrType::Agg(id));
        }
        if self.building.contains(&key) {
            let name = self.checked.def(def_id).name.clone();
            self.recursive_type_error(&name, span);
            return None;
        }
        let def = self.checked.def(def_id).clone();
        let module = def.module;
        let info = match def.kind {
            DefKind::Struct(s) => s,
            _ => return None,
        };
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&sanitize(&info.name), idx);
        self.agg_keys.insert(key.clone(), idx);
        self.building.insert(key.clone());
        self.aggregates.push(IrAgg {
            c_name,
            size: 0,
            align: 1,
            kind: IrAggKind::Struct {
                def_id: def_id.0,
                name: info.name.clone(),
                is_extern: info.is_extern,
                fields: Vec::new(),
            },
        });
        let mut field_tys = Vec::new();
        for f in &self.checked.struct_fields(def_id, args) {
            let Some(ity) = self.ir_type(&f.ty, f.span) else {
                self.building.remove(&key);
                return None;
            };
            let _ = module;
            field_tys.push((f.name.clone(), ity));
        }
        let (fields, size, align) = self.layout_fields(&field_tys, info.is_extern);
        self.aggregates[idx as usize] = IrAgg {
            c_name: self.aggregates[idx as usize].c_name.clone(),
            size,
            align,
            kind: IrAggKind::Struct {
                def_id: def_id.0,
                name: info.name,
                is_extern: info.is_extern,
                fields,
            },
        };
        self.building.remove(&key);
        Some(IrType::Agg(idx))
    }

    fn intern_tuple(&mut self, tys: Vec<IrType>, span: Span) -> Option<IrType> {
        let key = AggKey::Tuple(tys.clone());
        if let Some(&id) = self.agg_keys.get(&key) {
            return Some(IrType::Agg(id));
        }
        if self.building.contains(&key) {
            self.recursive_type_error("tuple", span);
            return None;
        }
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&format!("Tuple_{}", idx), idx);
        self.agg_keys.insert(key.clone(), idx);
        self.building.insert(key.clone());
        self.aggregates.push(IrAgg {
            c_name,
            size: 0,
            align: 1,
            kind: IrAggKind::Tuple { fields: Vec::new() },
        });
        let field_tys: Vec<(String, IrType)> = tys
            .iter()
            .enumerate()
            .map(|(i, t)| (i.to_string(), *t))
            .collect();
        let (fields, size, align) = self.layout_fields(&field_tys, false);
        self.aggregates[idx as usize] = IrAgg {
            c_name: self.aggregates[idx as usize].c_name.clone(),
            size,
            align,
            kind: IrAggKind::Tuple { fields },
        };
        self.building.remove(&key);
        Some(IrType::Agg(idx))
    }

    fn intern_enum(
        &mut self,
        def_id: levy_sema::types::DefId,
        var_mode: bool,
        args: &[levy_sema::types::GenericArg],
        span: Span,
    ) -> Option<IrType> {
        if var_mode {
            self.not_impl("M7", "variable-mode enums (`Enum..`) in generated code", span);
            return None;
        }
        let key = AggKey::Enum(def_id.0, var_mode, format!("{:?}", args));
        if let Some(&id) = self.agg_keys.get(&key) {
            return Some(IrType::Agg(id));
        }
        if self.building.contains(&key) {
            let name = self.checked.def(def_id).name.clone();
            self.recursive_type_error(&name, span);
            return None;
        }
        let def = self.checked.def(def_id).clone();
        let module = def.module;
        let info = match def.kind {
            DefKind::Enum(e) => e,
            _ => return None,
        };
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&sanitize(&info.name), idx);
        self.agg_keys.insert(key.clone(), idx);
        self.building.insert(key.clone());
        self.aggregates.push(IrAgg {
            c_name,
            size: 1,
            align: 1,
            kind: IrAggKind::Enum {
                def_id: def_id.0,
                name: info.name.clone(),
                variants: Vec::new(),
                tag_size: 1,
                payload_offset: 1,
                payload_size: 0,
            },
        });
        let tag_size = if info.variants.len() <= 256 { 1u64 } else { 2u64 };
        let payload_offset = tag_size;
        let mut variants = Vec::new();
        let mut max_payload = 0u64;
        let variants_sub = self.checked.enum_variants(def_id, args);
        for v in &variants_sub {
            let mut field_tys: Vec<(String, IrType)> = Vec::new();
            match &v.kind {
                levy_sema::types::VariantKindInfo::Unit => {}
                levy_sema::types::VariantKindInfo::Tuple(ts) => {
                    for (i, t) in ts.iter().enumerate() {
                        let Some(ity) = self.ir_type(t, v.span) else {
                            self.building.remove(&key);
                            return None;
                        };
                        field_tys.push((i.to_string(), ity));
                    }
                }
                levy_sema::types::VariantKindInfo::Struct(fs) => {
                    for f in fs {
                        let Some(ity) = self.ir_type(&f.ty, f.span) else {
                            self.building.remove(&key);
                            return None;
                        };
                        field_tys.push((f.name.clone(), ity));
                    }
                }
            }
            let _ = module;
            let mut plain = Vec::new();
            for (n, t) in &field_tys {
                plain.push((n.clone(), *t));
            }
            let (_, _, _) = (tag_size, payload_offset, &plain);
            // Lay out payload fields relative to the start of the payload, then
            // shift offsets to absolute offsets within the enum aggregate.
            let (mut fields, payload_total, _) = self.layout_fields(&plain, false);
            // For empty payloads layout_fields returns 1 for C size; the
            // payload contribution for a unit variant is zero.
            let payload_size = if fields.is_empty() { 0 } else { payload_total };
            for f in &mut fields {
                f.offset += payload_offset;
            }
            max_payload = max_payload.max(payload_size);
            variants.push(IrVariant {
                name: v.name.clone(),
                fields,
                payload_size,
            });
        }
        let size = (payload_offset + max_payload).max(1);
        self.aggregates[idx as usize] = IrAgg {
            c_name: self.aggregates[idx as usize].c_name.clone(),
            size,
            align: 1,
            kind: IrAggKind::Enum {
                def_id: def_id.0,
                name: info.name,
                variants,
                tag_size,
                payload_offset,
                payload_size: max_payload,
            },
        };
        self.building.remove(&key);
        Some(IrType::Agg(idx))
    }

    fn array_length(&mut self, len: &levy_sema::ConstVal, span: Span) -> Option<u64> {
        let n = len.eval().and_then(|n| u64::try_from(n).ok());
        if n.is_none() {
            self.failed = true;
            self.diags.push(Diagnostic::error("E0804", "array length is not a non-negative compile-time constant", span));
        }
        n
    }

    fn intern_array(&mut self, elem: IrType, len: u64, span: Span) -> Option<IrType> {
        let key = AggKey::Array(elem, len);
        if let Some(&id) = self.agg_keys.get(&key) {
            return Some(IrType::Agg(id));
        }
        let _ = span;
        let (elem_size, _) = self.ir_size_align(elem);
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&format!("Arr_{}_{}", idx, len), idx);
        let size = elem_size.saturating_mul(len).max(1);
        self.aggregates.push(IrAgg {
            c_name,
            size,
            align: 1,
            kind: IrAggKind::Array { elem, elem_size, len },
        });
        self.agg_keys.insert(key, idx);
        Some(IrType::Agg(idx))
    }

    fn intern_bounded(&mut self, elem: IrType, cap: u64, span: Span) -> Option<IrType> {
        let key = AggKey::Bounded(elem, cap);
        if let Some(&id) = self.agg_keys.get(&key) {
            return Some(IrType::Agg(id));
        }
        let _ = span;
        let (elem_size, _) = self.ir_size_align(elem);
        let len_size: u64 = if cap <= u8::MAX as u64 {
            1
        } else if cap <= u16::MAX as u64 {
            2
        } else if cap <= u32::MAX as u64 {
            4
        } else {
            8
        };
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&format!("Bnd_{}_{}", idx, cap), idx);
        let size = len_size.saturating_add(elem_size.saturating_mul(cap)).max(1);
        self.aggregates.push(IrAgg {
            c_name,
            size,
            align: 1,
            kind: IrAggKind::Bounded { elem, elem_size, cap, len_size },
        });
        self.agg_keys.insert(key, idx);
        Some(IrType::Agg(idx))
    }

    fn intern_dyn(&mut self, elem: IrType, seq: DynSeqKind, span: Span) -> Option<IrType> {
        let key = AggKey::DynArray(elem, seq);
        if let Some(&id) = self.agg_keys.get(&key) {
            return Some(IrType::Agg(id));
        }
        let _ = span;
        let (elem_size, _) = self.ir_size_align(elem);
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&format!("Dyn_{}", idx), idx);
        self.aggregates.push(IrAgg {
            c_name,
            size: 32,
            align: 8,
            kind: IrAggKind::DynArray { elem, elem_size, seq },
        });
        self.agg_keys.insert(key, idx);
        Some(IrType::Agg(idx))
    }

    fn intern_slice(&mut self, elem: IrType, is_const: bool, span: Span) -> Option<IrType> {
        let key = AggKey::Slice(elem, is_const);
        if let Some(&id) = self.agg_keys.get(&key) {
            return Some(IrType::Agg(id));
        }
        let _ = span;
        let (elem_size, _) = self.ir_size_align(elem);
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&format!("Slice_{}", idx), idx);
        self.aggregates.push(IrAgg {
            c_name,
            size: 16,
            align: 8,
            kind: IrAggKind::Slice { elem, elem_size, is_const },
        });
        self.agg_keys.insert(key, idx);
        Some(IrType::Agg(idx))
    }

    fn intern_optional(&mut self, inner: IrType, span: Span) -> Option<IrType> {
        let key = AggKey::Optional(inner);
        if let Some(&id) = self.agg_keys.get(&key) {
            return Some(IrType::Agg(id));
        }
        if self.building.contains(&key) {
            self.recursive_type_error("optional", span);
            return None;
        }
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&format!("Opt_{}", idx), idx);
        self.agg_keys.insert(key.clone(), idx);
        self.building.insert(key.clone());
        let (inner_size, _) = self.ir_size_align(inner);
        let is_handle = matches!(
            inner,
            IrType::Agg(i)
                if matches!(
                    self.aggregates.get(i as usize).map(|a| &a.kind),
                    Some(IrAggKind::Handle)
                )
        );
        let (payload_offset, size, niche) = if is_handle {
            (0u64, inner_size.max(16), true)
        } else {
            let po = 8u64;
            let has_payload = !matches!(inner, IrType::Unit | IrType::Never) && inner_size > 0;
            (po, if has_payload { po + inner_size } else { 8 }, false)
        };
        self.aggregates.push(IrAgg {
            c_name,
            size,
            align: 1,
            kind: IrAggKind::Optional { inner, inner_size, payload_offset, niche },
        });
        self.building.remove(&key);
        Some(IrType::Agg(idx))
    }

    fn intern_error_union(&mut self, ok: IrType, err: IrType, span: Span) -> Option<IrType> {
        let key = AggKey::ErrorUnion(ok, err);
        if let Some(&id) = self.agg_keys.get(&key) {
            return Some(IrType::Agg(id));
        }
        if self.building.contains(&key) {
            self.recursive_type_error("error union", span);
            return None;
        }
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&format!("Res_{}", idx), idx);
        self.agg_keys.insert(key.clone(), idx);
        self.building.insert(key.clone());
        let (ok_size, _) = self.ir_size_align(ok);
        let (err_size, _) = self.ir_size_align(err);
        let has_ok = !matches!(ok, IrType::Unit | IrType::Never) && ok_size > 0;
        let has_err = !matches!(err, IrType::Unit | IrType::Never) && err_size > 0;
        let payload_offset = 8u64;
        let payload = match (has_ok, has_err) {
            (true, true) => ok_size.max(err_size),
            (true, false) => ok_size,
            (false, true) => err_size,
            (false, false) => 0,
        };
        let size = if payload > 0 { payload_offset + payload } else { 8 };
        self.aggregates.push(IrAgg {
            c_name,
            size,
            align: 1,
            kind: IrAggKind::ErrorUnion {
                ok,
                ok_size,
                err,
                err_size,
                payload_offset,
            },
        });
        self.building.remove(&key);
        Some(IrType::Agg(idx))
    }

    fn intern_handle(&mut self, span: Span) -> IrType {
        let key = AggKey::Handle;
        if let Some(&id) = self.agg_keys.get(&key) {
            return IrType::Agg(id);
        }
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name("Handle", idx);
        self.agg_keys.insert(key, idx);
        self.aggregates.push(IrAgg {
            c_name,
            size: 16,
            align: 1,
            kind: IrAggKind::Handle,
        });
        let _ = span;
        IrType::Agg(idx)
    }

    fn intern_pool(&mut self, elem: IrType, span: Span) -> IrType {
        let key = AggKey::Pool(elem);
        if let Some(&id) = self.agg_keys.get(&key) {
            return IrType::Agg(id);
        }
        let _ = span;
        let (elem_size, _) = self.ir_size_align(elem);
        let idx = self.aggregates.len() as u32;
        let c_name = self.unique_c_name(&format!("Pool_{}", idx), idx);
        self.agg_keys.insert(key, idx);
        self.aggregates.push(IrAgg {
            c_name,
            size: 40,
            align: 1,
            kind: IrAggKind::Pool { elem, elem_size },
        });
        IrType::Agg(idx)
    }

    fn intern_queue(&mut self, elem: IrType, elem_size: u64) -> u32 {
        if let Some(&id) = self.queue_keys.get(&elem) {
            // Recompute size in case the aggregate layout was finalised after
            // the first interning attempt.
            self.queue_types[id as usize].elem_size = elem_size;
            return id;
        }
        let id = self.queue_types.len() as u32;
        self.queue_types.push(IrQueue { elem, elem_size });
        self.queue_keys.insert(elem, id);
        id
    }

    fn intern_ref(&mut self, inner: IrType, is_const: bool) -> IrType {
        let key = (inner, is_const);
        if let Some(&id) = self.ref_keys.get(&key) {
            return IrType::Ref(id);
        }
        let id = self.refs.len() as u32;
        self.refs.push(IrRef { inner, is_const });
        self.ref_keys.insert(key, id);
        IrType::Ref(id)
    }

    fn array_like(&self, t: IrType) -> Option<ArrayLikeInfo> {
        array_like_info(&self.aggregates, t)
    }

    fn agg_fields(&self, t: IrType) -> Option<&[IrField]> {
        match t {
            IrType::Agg(i) => match &self.aggregates.get(i as usize)?.kind {
                IrAggKind::Struct { fields, .. } => Some(fields),
                IrAggKind::Tuple { fields } => Some(fields),
                IrAggKind::Enum { .. }
                | IrAggKind::Array { .. }
                | IrAggKind::Bounded { .. }
                | IrAggKind::Slice { .. }
                | IrAggKind::DynArray { .. }
                | IrAggKind::Optional { .. }
                | IrAggKind::ErrorUnion { .. }
                | IrAggKind::Handle
                | IrAggKind::Pool { .. } => None,
            },
            _ => None,
        }
    }

    fn field_offset(&self, agg_ty: IrType, name: &str, span: Span) -> Option<u64> {
        let fields = self.agg_fields(agg_ty)?;
        match fields.iter().find(|f| f.name == name) {
            Some(f) => Some(f.offset),
            None => {
                let _ = span;
                None
            }
        }
    }

    fn tuple_field_offset(&self, agg_ty: IrType, index: u32) -> Option<(u64, IrType)> {
        let fields = self.agg_fields(agg_ty)?;
        fields.get(index as usize).map(|f| (f.offset, f.ty))
    }

    fn lower_fn(
        &mut self,
        def_id: u32,
        module: usize,
        fn_node: levy_ast::NodeId,
        info: &FnInfo,
    ) -> Option<IrFunction> {
        self.failed = false;
        self.current_fn_node = fn_node.0;
        self.next_defer_id = 0;
        let span = info.span;
        let ret_stack_param = levy_analysis::type_needs_stack(self.checked, &info.ret);
        self.current_fn_has_ret_stack = ret_stack_param;
        self.current_temp_stack = self.plan.temp_stack.get(&def_id).copied().unwrap_or(0);
        let ret = match self.ir_type(&info.ret, info.signature_span) {
            Some(t) => t,
            None => return None,
        };
        let nrvo_local = if ret_stack_param {
            info.body.and_then(|b| self.find_nrvo_local(module, b, &info.ret, fn_node.0))
        } else {
            None
        };
        self.current_nrvo_local = nrvo_local;
        let mut params = Vec::new();
        for p in &info.params {
            let Some(t) = self.ir_type(&p.ty, p.span) else {
                return None;
            };
            let name = self
                .checked
                .locals
                .get(p.local.0 as usize)
                .map(|l| l.name.clone())
                .unwrap_or_else(|| format!("p{}", p.local.0));
            let decl_span = self
                .checked
                .locals
                .get(p.local.0 as usize)
                .map(|l| l.decl_span)
                .unwrap_or(p.span);
            self.ensure_local_with_ty(p.local.0, t, &name, decl_span, true, fn_node.0);
            params.push(IrParam { local: p.local.0, ty: t });
        }
        self.current_fn_name = info
            .contract_name
            .clone()
            .unwrap_or_else(|| info.name.clone());
        self.current_contracts = IrFunctionContracts::default();
        self.cur_result_local = None;
        self.cur_err_local = None;
        self.old_map.clear();
        self.local_remap.clear();
        let decl_contracts = match self.checked.loaded.modules[module].ast.kind(fn_node).clone() {
            levy_ast::NodeKind::Fn(d) => d.contracts.clone(),
            _ => Vec::new(),
        };
        let has_ensures = decl_contracts.iter().any(|c| c.kind == levy_ast::ContractKind::Ensures);
        let has_ensures_err = decl_contracts.iter().any(|c| c.kind == levy_ast::ContractKind::EnsuresErr);
        let result_ty = match info.ret.strip_refined() {
            Ty::ErrorUnion(ok, _) => (**ok).clone(),
            Ty::Optional(inner) => (**inner).clone(),
            _ => info.ret.clone(),
        };
        let err_ty = match info.ret.strip_refined() {
            Ty::ErrorUnion(_, e) => Some((**e).clone()),
            Ty::Optional(_) => Some(Ty::Unit),
            Ty::Unit | Ty::Never | Ty::Error => None,
            other => Some(other.clone()),
        };
        let ret_refinement = match &info.ret {
            Ty::Refined(_, rid) => Some(*rid),
            _ => None,
        };
        let mut prelude: Vec<IrStmt> = Vec::new();
        if has_ensures || ret_refinement.is_some() {
            let Some(rty) = self.ir_type(&result_ty, info.signature_span) else { return None };
            let lid = self.new_synthetic_local(rty, "__result", info.signature_span);
            self.cur_result_local = Some(lid);
            self.current_contracts.result_local = Some(lid);
            prelude.push(IrStmt::Let { local: lid, init: None, span: info.signature_span });
        }
        if has_ensures_err {
            if let Some(et) = &err_ty {
                if let Some(eity) = self.ir_type(et, info.signature_span) {
                    if !matches!(eity, IrType::Unit | IrType::Never) {
                        let lid = self.new_synthetic_local(eity, "__err", info.signature_span);
                        self.cur_err_local = Some(lid);
                        self.current_contracts.err_local = Some(lid);
                        prelude.push(IrStmt::Let { local: lid, init: None, span: info.signature_span });
                    }
                }
            }
        }
        // Parameter refinements, in declaration order.
        for p in &info.params {
            for rid in Self::refinement_ids(&p.ty) {
                if !self.refinement_available(rid) {
                    continue;
                }
                let (cond, text, _, _cspan) = match self.lower_refinement_pred(rid, p.local) {
                    Some(x) => x,
                    None => return None,
                };
                let id = self.add_contract(
                    &self.current_fn_name.clone(),
                    text,
                    p.span,
                    IrContractKind::Refinement,
                    IrCheckGate::Requires,
                );
                prelude.push(IrStmt::ContractCheck { id, cond, span: p.span });
            }
        }
        // Preconditions (`requires`) in source order.
        for c in &decl_contracts {
            if c.kind != levy_ast::ContractKind::Requires {
                continue;
            }
            let ast = &self.checked.loaded.modules[module].ast;
            let span = ast.span(c.expr);
            let cond = match self.lower_contract_expr(module, c.expr) {
                Some(x) => x,
                None => return None,
            };
            let text = self.contract_text_span(module, c.expr_span);
            let id = self.add_contract(
                &self.current_fn_name.clone(),
                text,
                c.span,
                IrContractKind::Requires,
                IrCheckGate::Requires,
            );
            prelude.push(IrStmt::ContractCheck { id, cond, span });
        }
        // `old(...)` snapshots, in source order of clauses, only used in postconditions.
        let mut old_calls: Vec<levy_ast::NodeId> = Vec::new();
        for c in &decl_contracts {
            if matches!(c.kind, levy_ast::ContractKind::Ensures | levy_ast::ContractKind::EnsuresErr) {
                self.collect_old_calls(module, c.expr, &mut old_calls);
            }
        }
        let mut snap_items: Vec<(levy_ast::NodeId, u32, levy_ast::NodeId, Ty, Span)> = Vec::new();
        let mut old_by_text: HashMap<String, u32> = HashMap::new();
        for old_node in old_calls {
            let ast = &self.checked.loaded.modules[module].ast;
            let arg = match ast.expr(old_node).clone() {
                levy_ast::ExprKind::Call { args, .. } if !args.is_empty() => args[0],
                _ => continue,
            };
            let span = ast.span(old_node);
            let arg_text = self.contract_text(module, arg);
            if let Some(&local) = old_by_text.get(&arg_text) {
                self.old_map.insert(old_node, local);
                continue;
            }
            let arg_ty = self.checked.node_ty(module, arg).clone();
            let Some(irty) = self.ir_type(&arg_ty, span) else { return None };
            let local = self.new_synthetic_local(irty, "__old", span);
            self.old_map.insert(old_node, local);
            old_by_text.insert(arg_text, local);
            snap_items.push((old_node, local, arg, arg_ty, span));
        }
        for (_old_node, local, arg, arg_ty, span) in snap_items {
            let init = match self.lower_expr_as(module, arg, &arg_ty) {
                Some(x) => x,
                None => return None,
            };
            prelude.push(IrStmt::ContractSnapshot { local, init, span });
        }
        self.current_ret_ty = Some(info.ret.clone());
        let saved_dest = self.dest_stack;
        if ret_stack_param {
            self.dest_stack = Some(RET_DST_STACK);
        }
        let mut body = info.body.map(|b| {
            let mut blk = self.lower_block(module, b);
            if let Some(tail_node) = self
                .checked
                .loaded
                .modules[module]
                .ast
                .block(b)
                .and_then(|bl| bl.tail)
            {
                if let Some(t) = blk.tail.take() {
                    let tail_ty = self.checked.node_ty(module, tail_node).clone();
                    let c = self
                        .coerce_to(module, *t, &tail_ty, &info.ret, info.span)
                        .unwrap_or_else(|| IrExpr {
                            kind: IrExprKind::Error,
                            ty: self
                                .ir_type(&info.ret, info.span)
                                .unwrap_or(IrType::Unit),
                            span: info.span,
                        });
                    blk.tail = Some(Box::new(c));
                }
            }
            blk
        });
        // Postconditions are emitted after the body so contract table IDs follow
        // loop contract entries (LEVY_SPEC §9.12 table order).
        for c in &decl_contracts {
            match c.kind {
                levy_ast::ContractKind::Ensures => {
                    let ast = &self.checked.loaded.modules[module].ast;
                    let span = ast.span(c.expr);
                    let cond = match self.lower_contract_expr(module, c.expr) {
                        Some(x) => x,
                        None => return None,
                    };
                    let text = self.contract_text_span(module, c.expr_span);
                    let id = self.add_contract(
                        &self.current_fn_name.clone(),
                        text,
                        c.span,
                        IrContractKind::Ensures,
                        IrCheckGate::Full,
                    );
                    self.current_contracts.ensures.push(IrPostCheck { id, cond, target_variant: None, span });
                }
                levy_ast::ContractKind::EnsuresErr => {
                    let ast = &self.checked.loaded.modules[module].ast;
                    let span = ast.span(c.expr);
                    let cond = match self.lower_contract_expr(module, c.expr) {
                        Some(x) => x,
                        None => return None,
                    };
                    let text = self.contract_text_span(module, c.expr_span);
                    let variant = match (&c.target, &err_ty) {
                        (Some(levy_ast::ErrorTarget::Named { variant: Some(v), .. }), Some(et)) => {
                            match et.strip_refined() {
                                Ty::Enum { def, .. } => match self.checked.def(*def).kind.clone() {
                                    DefKind::Enum(info_e) => {
                                        info_e.variants.iter().position(|x| x.name == v.text).map(|i| i as u32)
                                    }
                                    _ => None,
                                },
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    let id = self.add_contract(
                        &self.current_fn_name.clone(),
                        text,
                        c.span,
                        IrContractKind::EnsuresErr,
                        IrCheckGate::Full,
                    );
                    self.current_contracts.ensures_err.push(IrPostCheck { id, cond, target_variant: variant, span });
                }
                levy_ast::ContractKind::Requires => {}
            }
        }
        for rid in Self::refinement_ids(&info.ret) {
            if !self.refinement_available(rid) {
                // Externally declared return predicates are checked by the
                // defining boundary when available.
            } else if let Some(dest) = self.cur_result_local {
                let (cond, text, _m, _cspan) = match self.lower_refinement_pred_named(rid, LocalId(dest), "result") {
                    Some(x) => x,
                    None => return None,
                };
                let id = self.add_contract(
                    &self.current_fn_name.clone(),
                    text,
                    info.signature_span,
                    IrContractKind::Refinement,
                    IrCheckGate::Full,
                );
                self.current_contracts.return_refinements.push(IrPostCheck {
                    id,
                    cond,
                    target_variant: None,
                    span: info.signature_span,
                });
            }
        }
        if let Some(blk) = body.as_mut() {
            if !prelude.is_empty() {
                let mut all = prelude;
                all.extend(blk.stmts.drain(..));
                blk.stmts = all;
            }
        }
        self.dest_stack = saved_dest;
        self.current_ret_ty = None;
        self.current_nrvo_local = None;
        self.current_fn_has_ret_stack = false;
        if self.failed {
            return None;
        }
        let is_entry = module == self.checked.loaded.entry && info.name == "main";
        let stack_base = self.plan.fn_base.get(&def_id).copied().unwrap_or(0);
        let stack_count = self.plan.fn_count.get(&def_id).copied().unwrap_or(1);
        let temp_stack = self.plan.temp_stack.get(&def_id).copied().unwrap_or(stack_base);
        let linkage = match &info.linkage {
            FnLinkage::Normal => IrLinkage::Normal,
            FnLinkage::Extern { library, symbol } => IrLinkage::Extern {
                library: library.clone(),
                symbol: symbol.clone().unwrap_or_else(|| info.name.clone()),
            },
            FnLinkage::Export { symbol } => IrLinkage::Export {
                symbol: symbol.clone().unwrap_or_else(|| info.name.clone()),
            },
        };
        Some(IrFunction {
            def_id,
            module,
            name: info.name.clone(),
            c_name: format!("levy_fn_m{}_{}", module, sanitize(&info.name)),
            params,
            ret,
            body,
            span,
            signature_span: info.signature_span,
            is_entry,
            is_thread: info.is_thread,
            linkage,
            fn_node: fn_node.0,
            stack_base,
            stack_count,
            temp_stack,
            ret_stack_param,
            nrvo_local,
            contracts: self.current_contracts.clone(),
            used_globals: self
                .checked
                .thread_globals
                .get(&def_id)
                .cloned()
                .unwrap_or_default(),
        })
    }

    fn find_nrvo_local(&self, module: usize, body: levy_ast::NodeId, ret_ty: &Ty, fn_node: u32) -> Option<u32> {
        fn walk(
            checked: &CheckedProgram,
            module: usize,
            node: levy_ast::NodeId,
            out: &mut Vec<u32>,
        ) {
            let ast = &checked.loaded.modules[module].ast;
            match ast.kind(node) {
                levy_ast::NodeKind::Block(b) => {
                    for &s in &b.stmts {
                        walk(checked, module, s, out);
                    }
                    if let Some(t) = b.tail {
                        walk(checked, module, t, out);
                    }
                }
                levy_ast::NodeKind::Stmt(st) => match st {
                    levy_ast::StmtKind::Let { init, .. } => {
                        if let Some(i) = init {
                            walk(checked, module, *i, out);
                        }
                    }
                    levy_ast::StmtKind::Assign { lhs, rhs, .. } => {
                        walk(checked, module, *lhs, out);
                        walk(checked, module, *rhs, out);
                    }
                    levy_ast::StmtKind::Expr { expr, .. } => walk(checked, module, *expr, out),
                    levy_ast::StmtKind::Defer { body, .. } => walk(checked, module, *body, out),
                    levy_ast::StmtKind::Guard { kind, .. } => match kind {
                        levy_ast::GuardKind::Let { expr, else_block, .. } => {
                            walk(checked, module, *expr, out);
                            walk(checked, module, *else_block, out);
                        }
                        levy_ast::GuardKind::Expr { cond, else_block, .. } => {
                            walk(checked, module, *cond, out);
                            if let Some(e) = else_block {
                                walk(checked, module, *e, out);
                            }
                        }
                    },
                    levy_ast::StmtKind::Assert { cond, .. } => walk(checked, module, *cond, out),
                },
                levy_ast::NodeKind::Expr(e) => match e {
                    levy_ast::ExprKind::Return(Some(inner)) => {
                        let id = match ast.expr(*inner) {
                            levy_ast::ExprKind::Path { qual, .. } if qual.len() == 1 => {
                                match checked.resolution(module, *inner) {
                                    Resolution::Local(l) => l.0,
                                    _ => u32::MAX,
                                }
                            }
                            _ => u32::MAX,
                        };
                        out.push(id);
                        walk(checked, module, *inner, out);
                    }
                    levy_ast::ExprKind::Return(None) => out.push(u32::MAX),
                    levy_ast::ExprKind::Block(b) => walk(checked, module, *b, out),
                    levy_ast::ExprKind::If { cond, then_block, else_branch, .. } => {
                        walk(checked, module, *cond, out);
                        walk(checked, module, *then_block, out);
                        if let Some(e) = else_branch {
                            walk(checked, module, *e, out);
                        }
                    }
                    levy_ast::ExprKind::Match { scrut, arms } => {
                        walk(checked, module, *scrut, out);
                        for &a in arms {
                            if let levy_ast::NodeKind::MatchArm(arm) = ast.kind(a) {
                                walk(checked, module, arm.body, out);
                            }
                        }
                    }
                    levy_ast::ExprKind::While { cond, body, .. } => {
                        walk(checked, module, *cond, out);
                        walk(checked, module, *body, out);
                    }
                    levy_ast::ExprKind::Loop { body } => walk(checked, module, *body, out),
                    levy_ast::ExprKind::For { iter, range_end, body, .. } => {
                        walk(checked, module, *iter, out);
                        if let Some((e, _)) = range_end {
                            walk(checked, module, *e, out);
                        }
                        walk(checked, module, *body, out);
                    }
                    levy_ast::ExprKind::Binary { lhs, rhs, .. } => {
                        walk(checked, module, *lhs, out);
                        walk(checked, module, *rhs, out);
                    }
                    levy_ast::ExprKind::Unary { expr, .. } => walk(checked, module, *expr, out),
                    levy_ast::ExprKind::Call { callee, args } => {
                        walk(checked, module, *callee, out);
                        for &a in args {
                            walk(checked, module, a, out);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        let mut ids = Vec::new();
        walk(self.checked, module, body, &mut ids);
        // Also include the function body tail as a return path.
        if let Some(b) = self.checked.loaded.modules[module].ast.block(body) {
            if let Some(t) = b.tail {
                if let levy_ast::ExprKind::Path { qual, .. } = self.checked.loaded.modules[module].ast.expr(t) {
                    if qual.len() == 1 {
                        if let Resolution::Local(l) = self.checked.resolution(module, t) {
                            ids.push(l.0);
                        }
                    }
                } else if !matches!(self.checked.loaded.modules[module].ast.expr(t), levy_ast::ExprKind::Return(_)) {
                    ids.push(u32::MAX);
                }
            }
        }
        let first = *ids.first()?;
        if first == u32::MAX || ids.iter().any(|x| *x != first) {
            return None;
        }
        let l = self.checked.locals.get(first as usize)?;
        if l.fn_node.map(|n| n.0) != Some(fn_node) {
            return None;
        }
        if l.ty != *ret_ty {
            return None;
        }
        Some(first)
    }

    fn coerce_to(
        &mut self,
        module: usize,
        e: IrExpr,
        from: &Ty,
        to: &Ty,
        span: Span,
    ) -> Option<IrExpr> {
        let from_s = from.strip_refined();
        let to_s = to.strip_refined();
        if from_s.is_error() || to_s.is_error() || from_s == to_s {
            return Some(e);
        }
        if matches!(from_s, Ty::Never) {
            return Some(e);
        }
        if let Ty::Optional(to_inner) = to_s {
            if !matches!(from_s, Ty::Optional(_)) {
                let inner_expr = self.coerce_to(module, e, from, to_inner, span)?;
                let inner_expr = self.wrap_refined_value(module, inner_expr, to_inner, "value", span)?;
                let target_ty = self.ir_type(to, span)?;
                let agg = match target_ty {
                    IrType::Agg(i) => i,
                    _ => return Some(IrExpr { kind: IrExprKind::Error, ty: target_ty, span }),
                };
                return Some(IrExpr {
                    kind: IrExprKind::Some { agg, value: Box::new(inner_expr) },
                    ty: target_ty,
                    span,
                });
            }
        }
        if let Ty::ErrorUnion(ok, _err) = to_s {
            if !matches!(from_s, Ty::ErrorUnion(..)) {
                let ok_expr = self.coerce_to(module, e, from, ok, span)?;
                let ok_expr = self.wrap_refined_value(module, ok_expr, ok, "value", span)?;
                let target_ty = self.ir_type(to, span)?;
                let agg = match target_ty {
                    IrType::Agg(i) => i,
                    _ => return Some(IrExpr { kind: IrExprKind::Error, ty: target_ty, span }),
                };
                return Some(IrExpr {
                    kind: IrExprKind::Ok { agg, value: Box::new(ok_expr) },
                    ty: target_ty,
                    span,
                });
            }
        }
        let ref_to_array = matches!(
            from_s,
            Ty::Ref { inner, .. }
                if matches!(inner.strip_refined(), Ty::Array { .. } | Ty::ArraySeq { .. })
        );
        if (matches!(from_s, Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. })
            || ref_to_array)
            && matches!(to_s, Ty::Slice { .. })
        {
            let target_ty = self.ir_type(to, span)?;
            if e.ty == target_ty {
                return Some(e);
            }
            return Some(IrExpr {
                kind: IrExprKind::SliceFrom { base: Box::new(e) },
                ty: target_ty,
                span,
            });
        }
        Some(e)
    }

    fn lower_expr_as(
        &mut self,
        module: usize,
        node: levy_ast::NodeId,
        expected: &Ty,
    ) -> Option<IrExpr> {
        let actual = self.checked.node_ty(module, node).clone();
        let span = self.checked.loaded.modules[module].ast.span(node);
        let e = self.lower_expr(module, node)?;
        self.coerce_to(module, e, &actual, expected, span)
    }

    fn const_int(&self, module: usize, node: levy_ast::NodeId) -> Option<i64> {
        if let Some(v) = self.checked.node_const(module, node) {
            if let Some(n) = v.eval() {
                return i64::try_from(n).ok();
            }
        }
        let ast = &self.checked.loaded.modules[module].ast;
        match ast.kind(node) {
            levy_ast::NodeKind::Expr(levy_ast::ExprKind::IntLit { value, .. }) => {
                if *value <= i64::MAX as u64 { Some(*value as i64) } else { None }
            }
            levy_ast::NodeKind::Expr(levy_ast::ExprKind::CharLit(v)) => Some(*v as i64),
            levy_ast::NodeKind::Expr(levy_ast::ExprKind::Unary { op, expr }) => match op {
                levy_ast::UnaryOp::Neg => Some(-self.const_int(module, *expr)?),
                levy_ast::UnaryOp::BitNot => Some(!self.const_int(module, *expr)?),
                _ => None,
            },
            levy_ast::NodeKind::Expr(levy_ast::ExprKind::Binary { op, lhs, rhs, .. }) => {
                let a = self.const_int(module, *lhs)?;
                let b = self.const_int(module, *rhs)?;
                Some(match op {
                    levy_ast::BinOp::Add => a.checked_add(b)?,
                    levy_ast::BinOp::Sub => a.checked_sub(b)?,
                    levy_ast::BinOp::Mul => a.checked_mul(b)?,
                    levy_ast::BinOp::Div => {
                        if b == 0 { return None; }
                        a.checked_div(b)?
                    }
                    levy_ast::BinOp::Rem => {
                        if b == 0 { return None; }
                        a.checked_rem(b)?
                    }
                    levy_ast::BinOp::Shl => a.checked_shl(b as u32)?,
                    levy_ast::BinOp::Shr => a.checked_shr(b as u32)?,
                    levy_ast::BinOp::BitAnd => a & b,
                    levy_ast::BinOp::BitOr => a | b,
                    levy_ast::BinOp::BitXor => a ^ b,
                    _ => return None,
                })
            }
            levy_ast::NodeKind::Expr(levy_ast::ExprKind::Path { .. }) => {
                if let Resolution::Def(def) = self.checked.resolution(module, node) {
                    if let DefKind::Global(g) = self.checked.def(def).kind.clone() {
                        if g.kind == levy_ast::BindingKind::Const {
                            if let Some(init) = g.init {
                                return self.const_int(self.checked.def(def).module, init);
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn bce_safe_index(&self, module: usize, base_node: levy_ast::NodeId, index_node: levy_ast::NodeId) -> bool {
        let ast = &self.checked.loaded.modules[module].ast;
        let idx_local = match ast.expr(index_node) {
            levy_ast::ExprKind::Path { qual, .. } if qual.len() == 1 => match self.checked.resolution(module, index_node) {
                Resolution::Local(l) => l.0,
                _ => return false,
            },
            _ => return false,
        };
        let Some(loopc) = self.bce_loops.last() else { return false };
        if loopc.local != idx_local || loopc.inclusive {
            return false;
        }
        let Some(_) = loopc.start_const else { return false };
        let base_ty = self.checked.node_ty(module, base_node).clone();
        match &loopc.end {
            BceEnd::Const(n) => {
                if let Ty::Array { len, .. } = base_ty.strip_refined() {
                    *n <= len.eval().and_then(|v| u64::try_from(v).ok()).unwrap_or(0)
                } else {
                    false
                }
            }
            BceEnd::LenOfLocal(end_local) => {
                let base_local = match ast.expr(base_node) {
                    levy_ast::ExprKind::Path { qual, .. } if qual.len() == 1 => match self.checked.resolution(module, base_node) {
                        Resolution::Local(l) => l,
                        _ => return false,
                    },
                    _ => return false,
                };
                if base_local.0 != *end_local {
                    return false;
                }
                // The bound expression is evaluated once; require the base
                // binding itself not be reassigned inside the loop.
                let info = self.checked.local(base_local);
                !info.mutable && matches!(base_ty.strip_refined(), Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. })
            }
            BceEnd::Unknown => false,
        }
    }

    fn lower_block(&mut self, module: usize, block: levy_ast::NodeId) -> IrBlock {
        let b = self.checked.loaded.modules[module]
            .ast
            .block(block)
            .cloned()
            .unwrap_or(levy_ast::Block { stmts: Vec::new(), tail: None, span: Span::dummy() });
        let mut stmts = Vec::new();
        self.scope_stack_stack.push(Vec::new());
        for sid in b.stmts {
            if self.failed {
                break;
            }
            self.lower_stmt(module, sid, &mut stmts);
        }
        let mut tail = None;
        if let Some(tid) = b.tail {
            if !self.failed {
                // A tail control transfer is lowered as a statement.
                match self.checked.loaded.modules[module].ast.expr(tid) {
                    levy_ast::ExprKind::Return(_)
                    | levy_ast::ExprKind::Break(_)
                    | levy_ast::ExprKind::Continue
                    | levy_ast::ExprKind::Bail { .. }
                    | levy_ast::ExprKind::For { .. }
                    | levy_ast::ExprKind::While { .. }
                    | levy_ast::ExprKind::Loop { .. } => {
                        self.lower_stmt_expr(module, tid, &mut stmts);
                    }
                    _ => {
                        tail = self.lower_expr(module, tid).map(Box::new);
                    }
                }
            }
        }
        let scope_stacks = self.scope_stack_stack.pop().unwrap_or_default();
        IrBlock { stmts, tail, span: b.span, scope_stacks }
    }

    fn ensure_local_with_ty(
        &mut self,
        id: u32,
        ty: IrType,
        name: &str,
        span: Span,
        is_param: bool,
        fn_node: u32,
    ) {
        if self.added_locals.contains(&id) {
            return;
        }
        self.added_locals.insert(id);
        let stack_id = if self.current_nrvo_local == Some(id) && self.current_fn_has_ret_stack {
            Some(RET_DST_STACK)
        } else {
            self.plan.local_stack(levy_sema::types::LocalId(id))
        };
        self.locals.push(IrLocal {
            id,
            name: name.to_string(),
            ty,
            span,
            is_param,
            fn_node,
            stack_id,
            moved: false,
        });
    }

    fn ensure_local(&mut self, id: u32, span: Span) -> Option<IrType> {
        if let Some(l) = self.locals.iter().find(|l| l.id == id) {
            return Some(l.ty);
        }
        let cl = self.checked.locals.get(id as usize)?.clone();
        if cl.ty.is_error() {
            return Some(IrType::Unit);
        }
        let t = self.ir_type(&cl.ty, span)?;
        let fnn = cl.fn_node.map(|n| n.0).unwrap_or(self.current_fn_node);
        self.ensure_local_with_ty(id, t, &cl.name, cl.decl_span, false, fnn);
        Some(t)
    }

    fn new_synthetic_local(&mut self, ty: IrType, name: &str, span: Span) -> u32 {
        let id = self.next_synthetic_local;
        self.next_synthetic_local += 1;
        self.ensure_local_with_ty(id, ty, name, span, false, self.current_fn_node);
        id
    }

    fn contract_text(&self, module: usize, node: levy_ast::NodeId) -> String {
        let ast = &self.checked.loaded.modules[module].ast;
        self.contract_text_span(module, ast.span(node))
    }

    fn contract_text_span(&self, module: usize, span: Span) -> String {
        let src = &self.checked.modules[module].source_text;
        let start = (span.start as usize).min(src.len());
        let end = (span.end as usize).min(src.len()).max(start);
        src[start..end].trim().to_string()
    }

    fn add_contract(
        &mut self,
        fn_name: &str,
        expr: String,
        span: Span,
        kind: IrContractKind,
        gate: IrCheckGate,
    ) -> u32 {
        let id = self.contracts.len() as u32;
        self.contracts.push(IrContract {
            fn_name: fn_name.to_string(),
            expr,
            span,
            kind,
            gate,
        });
        id
    }

    fn lower_contract_expr(&mut self, module: usize, node: levy_ast::NodeId) -> Option<IrExpr> {
        let ty = self.checked.node_ty(module, node).clone();
        let e = self.lower_expr(module, node)?;
        let span = self.checked.loaded.modules[module].ast.span(node);
        self.coerce_to(module, e, &ty, &Ty::Bool, span)
    }

    fn lower_refinement_pred(
        &mut self,
        rid: u32,
        dest_local: LocalId,
    ) -> Option<(IrExpr, String, usize, Span)> {
        let dest_name = self.checked.locals.get(dest_local.0 as usize)
            .map(|l| l.name.clone())
            .or_else(|| self.locals.iter().find(|l| l.id == dest_local.0).map(|l| l.name.clone()))
            .unwrap_or_else(|| "result".to_string());
        self.lower_refinement_pred_named(rid, dest_local, &dest_name)
    }

    fn lower_refinement_pred_named(
        &mut self,
        rid: u32,
        dest_local: LocalId,
        dest_name: &str,
    ) -> Option<(IrExpr, String, usize, Span)> {
        let info = self.checked.refinements.get(rid as usize)?.clone();
        let saved_map = std::mem::take(&mut self.local_remap);
        self.local_remap.insert(info.bound_local, dest_local.0);
        let pred_ty = self.checked.node_ty(info.module, info.pred).clone();
        let saved = std::mem::replace(&mut self.in_refinement, true);
        let expr = self.lower_expr(info.module, info.pred);
        self.in_refinement = saved;
        self.local_remap = saved_map;
        let expr = expr?;
        let span = info.span;
        let expr = self.coerce_to(info.module, expr, &pred_ty, &Ty::Bool, span)?;
        let text = self.rename_ident_in_source_span(info.module, info.pred_span, &info.var_name, dest_name);
        Some((expr, text, info.module, span))
    }

    // A refinement of an alias must enforce the entire chain, base first.
    fn refinement_ids(mut ty: &Ty) -> Vec<u32> {
        let mut ids = Vec::new();
        while let Ty::Refined(base, rid) = ty {
            ids.push(*rid);
            ty = base;
        }
        ids.reverse();
        ids
    }

    fn wrap_refined_value(
        &mut self, module: usize, mut value: IrExpr,
        target: &Ty, dest_name: &str, span: Span,
    ) -> Option<IrExpr> {
        for rid in Self::refinement_ids(target) {
            value = self.wrap_refined_expr(module, value, rid, dest_name, span)?;
        }
        Some(value)
    }

    fn refinement_available(&self, rid: u32) -> bool {
        let Some(info) = self.checked.refinements.get(rid as usize) else {
            return false;
        };
        for (_, lid) in &info.extra_locals {
            if let Some(l) = self.checked.locals.get(lid.0 as usize) {
                if let Some(fnode) = l.fn_node {
                    if fnode.0 != self.current_fn_node {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn wrap_refined_expr(
        &mut self,
        _module: usize,
        value: IrExpr,
        rid: u32,
        dest_name: &str,
        span: Span,
    ) -> Option<IrExpr> {
        if !self.refinement_available(rid) {
            return Some(value);
        }
        let val_ty = value.ty;
        let tmp = self.new_synthetic_local(val_ty, &format!("__ref_{}", dest_name), span);
        let (cond, text, _m, _cspan) = self.lower_refinement_pred_named(rid, LocalId(tmp), dest_name)?;
        let id = self.add_contract(
            &self.current_fn_name.clone(),
            text,
            span,
            IrContractKind::Refinement,
            IrCheckGate::Full,
        );
        let stmts = vec![
            IrStmt::Let { local: tmp, init: Some(value), span },
            IrStmt::ContractCheck { id, cond, span },
        ];
        let tail = Box::new(IrExpr {
            kind: IrExprKind::Local(tmp),
            ty: val_ty,
            span,
        });
        Some(IrExpr {
            kind: IrExprKind::Block(IrBlock { stmts, tail: Some(tail), span, scope_stacks: Vec::new() }),
            ty: val_ty,
            span,
        })
    }

    fn rename_ident_in_source_span(&self, module: usize, span: Span, from: &str, to: &str) -> String {
        let raw = self.contract_text_span(module, span);
        let mut out = String::with_capacity(raw.len());
        let chars: Vec<char> = raw.chars().collect();
        let mut i = 0usize;
        let is_id_start = |c: char| c == '_' || c.is_ascii_alphabetic();
        let is_id_cont = |c: char| c == '_' || c.is_ascii_alphanumeric();
        while i < chars.len() {
            let c = chars[i];
            if is_id_start(c) {
                let start = i;
                i += 1;
                while i < chars.len() && is_id_cont(chars[i]) {
                    i += 1;
                }
                let ident: String = chars[start..i].iter().collect();
                if ident == from {
                    out.push_str(to);
                } else {
                    out.push_str(&ident);
                }
            } else {
                out.push(c);
                i += 1;
            }
        }
        out
    }

    fn lower_loop_contracts(
        &mut self,
        module: usize,
        contracts: &[levy_ast::LoopContract],
    ) -> IrLoopContracts {
        let mut out = IrLoopContracts::default();
        let fn_name = self.current_fn_name.clone();
        // Contract table order: all invariants in source order, then the
        // decreases pair (`measure >= 0`, `measure < old_measure`), regardless
        // of where the decreases clause appears relative to invariants.
        for clause in contracts.iter().filter(|c| c.kind == levy_ast::LoopContractKind::Invariant) {
            let clause_span = clause.span;
            let text = self.contract_text_span(module, clause.expr_span);
            let id = match self.lower_contract_expr(module, clause.expr) {
                Some(cond) => {
                    let id = self.add_contract(
                        &fn_name,
                        text,
                        clause_span,
                        IrContractKind::Invariant,
                        IrCheckGate::Full,
                    );
                    Some((id, cond))
                }
                None => {
                    self.failed = true;
                    None
                }
            };
            if let Some((id, cond)) = id {
                out.invariants.push(IrLoopCheck { id, cond, span: clause.expr_span });
            }
        }
        if let Some(clause) = contracts
            .iter()
            .find(|c| c.kind == levy_ast::LoopContractKind::Decreases)
        {
            let clause_span = clause.span;
            let text = self.contract_text_span(module, clause.expr_span);
            if let Some(measure) = self.lower_expr(module, clause.expr) {
                let mty = measure.ty;
                let prev_local = self.new_synthetic_local(mty, "__dec_prev", clause.expr_span);
                let id_ge = self.add_contract(
                    &fn_name,
                    format!("{} >= 0", text),
                    clause_span,
                    IrContractKind::Decreases,
                    IrCheckGate::Full,
                );
                let id_lt = self.add_contract(
                    &fn_name,
                    format!("{} < old_measure", text),
                    clause_span,
                    IrContractKind::Decreases,
                    IrCheckGate::Full,
                );
                out.decreases = Some(IrDecreases {
                    id_ge,
                    id_lt,
                    measure,
                    prev_local,
                    span: clause.expr_span,
                });
            } else {
                self.failed = true;
            }
        }
        out
    }

    fn inline_spec_call(
        &mut self,
        call_module: usize,
        def: levy_sema::types::DefId,
        arg_nodes: &[levy_ast::NodeId],
        span: Span,
        result_ty: &Ty,
    ) -> Option<IrExpr> {
        let def = self.checked.def(def).clone();
        let levy_sema::types::DefKind::Fn(f) = def.kind.clone() else { return None };
        if f.purity != Purity::Spec && !(self.in_refinement && f.purity == Purity::Pure) {
            return None;
        }
        let spec_mod = def.module;
        let body_node = f.body?;
        let outer_map = self.local_remap.clone();
        // Evaluate arguments in the caller context first (left-to-right).
        let mut arg_ir: Vec<IrExpr> = Vec::new();
        for (i, a) in arg_nodes.iter().enumerate() {
            let want = f.params.get(i).map(|p| p.ty.clone());
            let e = match &want {
                Some(t) => self.lower_expr_as(call_module, *a, t)?,
                None => self.lower_expr(call_module, *a)?,
            };
            arg_ir.push(e);
        }
        let mut new_map: HashMap<LocalId, u32> = HashMap::new();
        let mut stmts: Vec<IrStmt> = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let p_ir = self.ir_type(&p.ty, span)?;
            let fresh = self.new_synthetic_local(p_ir, &format!("__spec_{}", p.name), span);
            new_map.insert(p.local, fresh);
            if let Some(e) = arg_ir.get(i) {
                stmts.push(IrStmt::Let { local: fresh, init: Some(e.clone()), span });
            }
        }
        self.local_remap = new_map;
        let built: Option<Option<Box<IrExpr>>> = (|| -> Option<Option<Box<IrExpr>>> {
            let ast = self.checked.loaded.modules[spec_mod].ast.clone();
            let blk = ast.block(body_node).cloned();
            let mut tail: Option<Box<IrExpr>> = None;
            if let Some(blk) = blk {
                for sid in blk.stmts {
                    match ast.kind(sid).clone() {
                        levy_ast::NodeKind::Stmt(levy_ast::StmtKind::Let { pat, init, .. }) => {
                            let local = match self.checked.resolution(spec_mod, pat) {
                                Resolution::Local(l) => l,
                                _ => {
                                    // Try simple pattern path local by span.
                                    if let levy_ast::NodeKind::Pattern(levy_ast::PatternKind::Path { qual, .. }) = ast.kind(pat).clone() {
                                        qual.last().and_then(|n| self.find_local_by_span(spec_mod, &n.text, n.span))
                                            .unwrap_or(LocalId(u32::MAX))
                                    } else {
                                        LocalId(u32::MAX)
                                    }
                                }
                            };
                            if local.0 == u32::MAX {
                                return None;
                            }
                            let cl = self.checked.local(local).clone();
                            let ity = self.ir_type(&cl.ty, ast.span(sid)).unwrap_or(IrType::Unit);
                            let fresh = self.new_synthetic_local(ity, &format!("__spec_{}", cl.name), ast.span(sid));
                            self.local_remap.insert(local, fresh);
                            let init_ir = match init {
                                Some(i) => {
                                    let it = self.checked.node_ty(spec_mod, i).clone();
                                    let e = self.lower_expr(spec_mod, i)?;
                                    self.coerce_to(spec_mod, e, &it, &cl.ty, ast.span(sid))
                                }
                                None => None,
                            };
                            stmts.push(IrStmt::Let { local: fresh, init: init_ir, span: ast.span(sid) });
                        }
                        levy_ast::NodeKind::Stmt(levy_ast::StmtKind::Expr { expr, span, .. }) => {
                            if let levy_ast::ExprKind::Return(Some(e)) = ast.expr(expr).clone() {
                                let et = self.checked.node_ty(spec_mod, e).clone();
                                let ie = self.lower_expr(spec_mod, e)?;
                                let ie = self.coerce_to(spec_mod, ie, &et, &f.ret, span)?;
                                tail = Some(Box::new(ie));
                            }
                        }
                        _ => {}
                    }
                }
                if tail.is_none() {
                    if let Some(t) = blk.tail {
                        let tt = self.checked.node_ty(spec_mod, t).clone();
                        let ie = self.lower_expr(spec_mod, t)?;
                        let ie = self.coerce_to(spec_mod, ie, &tt, &f.ret, span)?;
                        tail = Some(Box::new(ie));
                    }
                }
            }
            Some(tail)
        })();
        self.local_remap = outer_map;
        let mut tail = built?;
        let out_ty = self.ir_type(result_ty, span)?;
        if let Some(t) = tail.as_mut() {
            if t.ty != out_ty && !matches!(out_ty, IrType::Unit | IrType::Never) {
                let from = t.ty;
                let tt = std::mem::replace(&mut **t, IrExpr { kind: IrExprKind::Error, ty: out_ty, span });
                **t = IrExpr {
                    kind: IrExprKind::Cast { expr: Box::new(tt), from, to: out_ty, mode: CastMode::AlwaysWrap },
                    ty: out_ty,
                    span,
                };
            }
        }
        Some(IrExpr {
            kind: IrExprKind::Block(IrBlock { stmts, tail, span, scope_stacks: Vec::new() }),
            ty: out_ty,
            span,
        })
    }

    fn collect_old_calls(&self, module: usize, node: levy_ast::NodeId, out: &mut Vec<levy_ast::NodeId>) {
        let ast = &self.checked.loaded.modules[module].ast;
        match ast.kind(node).clone() {
            levy_ast::NodeKind::Block(b) => {
                for s in &b.stmts {
                    self.collect_old_calls(module, *s, out);
                }
                if let Some(t) = b.tail { self.collect_old_calls(module, t, out); }
            }
            levy_ast::NodeKind::Stmt(s) => match s {
                levy_ast::StmtKind::Let { init: Some(i), .. } => self.collect_old_calls(module, i, out),
                levy_ast::StmtKind::Let { init: None, .. } => {}
                levy_ast::StmtKind::Assign { lhs, rhs, .. } => {
                    self.collect_old_calls(module, lhs, out);
                    self.collect_old_calls(module, rhs, out);
                }
                levy_ast::StmtKind::Expr { expr, .. } => self.collect_old_calls(module, expr, out),
                levy_ast::StmtKind::Defer { body, .. } => self.collect_old_calls(module, body, out),
                levy_ast::StmtKind::Guard { kind, .. } => match kind {
                    levy_ast::GuardKind::Let { expr, else_block, .. } => {
                        self.collect_old_calls(module, expr, out);
                        self.collect_old_calls(module, else_block, out);
                    }
                    levy_ast::GuardKind::Expr { cond, else_block, .. } => {
                        self.collect_old_calls(module, cond, out);
                        if let Some(e) = else_block { self.collect_old_calls(module, e, out); }
                    }
                },
                levy_ast::StmtKind::Assert { cond, .. } => self.collect_old_calls(module, cond, out),
            },
            levy_ast::NodeKind::Expr(e) => match e {
                levy_ast::ExprKind::Call { callee, args } => {
                    let is_old = matches!(self.checked.resolution(module, callee), Resolution::Old)
                        || matches!(ast.expr(callee), levy_ast::ExprKind::Path { qual, .. }
                            if qual.len() == 1 && qual[0].text == "old");
                    if is_old {
                        if !out.contains(&node) { out.push(node); }
                        for a in args { self.collect_old_calls(module, a, out); }
                        return;
                    }
                    self.collect_old_calls(module, callee, out);
                    for a in args { self.collect_old_calls(module, a, out); }
                }
                levy_ast::ExprKind::Unary { expr, .. } | levy_ast::ExprKind::Cast { expr, .. } => {
                    self.collect_old_calls(module, expr, out)
                }
                levy_ast::ExprKind::Binary { lhs, rhs, .. } => {
                    self.collect_old_calls(module, lhs, out);
                    self.collect_old_calls(module, rhs, out);
                }
                levy_ast::ExprKind::Field { base, .. } | levy_ast::ExprKind::TupleIndex { base, .. } => {
                    self.collect_old_calls(module, base, out)
                }
                levy_ast::ExprKind::Index { base, index } => {
                    self.collect_old_calls(module, base, out);
                    self.collect_old_calls(module, index, out);
                }
                levy_ast::ExprKind::Slice { base, lo, hi, .. } => {
                    self.collect_old_calls(module, base, out);
                    if let Some(l) = lo { self.collect_old_calls(module, l, out); }
                    if let Some(h) = hi { self.collect_old_calls(module, h, out); }
                }
                levy_ast::ExprKind::If { cond, then_block, else_branch, .. } => {
                    self.collect_old_calls(module, cond, out);
                    self.collect_old_calls(module, then_block, out);
                    if let Some(e) = else_branch { self.collect_old_calls(module, e, out); }
                }
                levy_ast::ExprKind::Match { scrut, arms } => {
                    self.collect_old_calls(module, scrut, out);
                    for a in arms {
                        if let levy_ast::NodeKind::MatchArm(arm) = ast.kind(a) {
                            if let Some(g) = arm.guard { self.collect_old_calls(module, g, out); }
                            self.collect_old_calls(module, arm.body, out);
                        }
                    }
                }
                levy_ast::ExprKind::Quant { lo, hi, body, .. } => {
                    self.collect_old_calls(module, lo, out);
                    self.collect_old_calls(module, hi, out);
                    self.collect_old_calls(module, body, out);
                }
                levy_ast::ExprKind::Builtin(levy_ast::Builtin::Copy(inner)) => {
                    self.collect_old_calls(module, inner, out)
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn mark_moved_expr(&mut self, expr: IrExpr) -> IrExpr {
        let is_endpoint_local = match &expr.kind {
            IrExprKind::Local(id) => {
                if let Some(l) = self.locals.iter_mut().find(|l| l.id == *id) {
                    if matches!(l.ty, IrType::Sender(_) | IrType::Receiver(_)) {
                        l.moved = true;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            _ => false,
        };
        if is_endpoint_local {
            let ty = expr.ty;
            let span = expr.span;
            IrExpr {
                kind: IrExprKind::Move(Box::new(expr)),
                ty,
                span,
            }
        } else {
            expr
        }
    }

    fn find_local_by_span(&self, module: usize, name: &str, span: Span) -> Option<LocalId> {
        self.checked
            .locals
            .iter()
            .enumerate()
            // Clones of generic functions have identical loop binding spans.
            .filter(|(_, l)| l.module == module && l.name == name && l.decl_span == span)
            .min_by_key(|(_, l)| l.fn_node.map(|n| n.0) != Some(self.current_fn_node))
            .map(|(i, _)| LocalId(i as u32))
    }

    fn local_for_node(&self, module: usize, node: levy_ast::NodeId, name: &str, span: Span) -> Option<LocalId> {
        if let Resolution::Local(l) = self.checked.resolution(module, node) {
            return Some(l);
        }
        self.find_local_by_span(module, name, span)
    }

    fn lower_stmt(&mut self, module: usize, sid: levy_ast::NodeId, out: &mut Vec<IrStmt>) {
        let ast = &self.checked.loaded.modules[module].ast;
        let sk = match ast.kind(sid) {
            levy_ast::NodeKind::Stmt(s) => s.clone(),
            _ => return,
        };
        let span = ast.span(sid);
        match sk {
            levy_ast::StmtKind::Let { kind, pat, init, ty, .. } => {
                let resolution = self.checked.resolution(module, pat);
                if let Resolution::Local(local) = resolution {
                    let lty = self.checked.local(local).ty.clone();
                    let Some(ity) = self.ir_type(&lty, span) else { return };
                    let lname = self.checked.local(local).name.clone();
                    let ldecl = self.checked.local(local).decl_span;
                    let lfn = self.checked.local(local).fn_node.map(|n| n.0).unwrap_or(self.current_fn_node);
                    self.ensure_local_with_ty(local.0, ity, &lname, ldecl, false, lfn);
                    let lid_stack = self.locals.iter().find(|l| l.id == local.0).and_then(|l| l.stack_id);
                    if let Some(sid) = lid_stack {
                        if sid != RET_DST_STACK {
                            if let Some(top) = self.scope_stack_stack.last_mut() {
                                if !top.contains(&sid) {
                                    top.push(sid);
                                }
                            }
                        }
                    }
                    let saved_dest = self.dest_stack;
                    if lid_stack.is_some() {
                        self.dest_stack = lid_stack;
                    }
                    let init_ir = match init {
                        Some(e) => match self.lower_expr_as(module, e, &lty) {
                            Some(x) => Some(x),
                            None => { self.dest_stack = saved_dest; return; }
                        },
                        None => None,
                    };
                    self.dest_stack = saved_dest;
                    let init_ir = init_ir.map(|e| self.mark_moved_expr(e));
                    let _ = (kind, ity);
                    out.push(IrStmt::Let { local: local.0, init: init_ir, span });
                    if init.is_none() { return; }
                    for rid in Self::refinement_ids(&lty) {
                        if !self.refinement_available(rid) { continue; }
                        match self.lower_refinement_pred(rid, local) {
                            Some((cond, text, _, _)) => {
                                let id = self.add_contract(
                                    &self.current_fn_name.clone(),
                                    text,
                                    span,
                                    IrContractKind::Refinement,
                                    IrCheckGate::Full,
                                );
                                out.push(IrStmt::ContractCheck { id, cond, span });
                            }
                            None => {
                                self.failed = true;
                                return;
                            }
                        }
                    }
                    return;
                }
                // Destructuring let: evaluate initializer once into a temporary
                // aggregate, then bind each component.
                let init_node = match init {
                    Some(e) => e,
                    None => {
                        out.push(IrStmt::Let { local: 0, init: None, span });
                        return;
                    }
                };
                let init_ty = self.checked.node_ty(module, ty.unwrap_or(init_node)).clone();
                let init_ir = match self.lower_expr_as(module, init_node, &init_ty)
                    .and_then(|value| self.wrap_refined_value(module, value, &init_ty, "_", span)) {
                    Some(x) => x,
                    None => return,
                };
                let init_ir_ty = init_ir.ty;
                let tmp_id = self.new_synthetic_local(init_ir_ty, "letpat", span);
                out.push(IrStmt::Let { local: tmp_id, init: Some(init_ir), span });
                let base = IrExpr {
                    kind: IrExprKind::Local(tmp_id),
                    ty: init_ir_ty,
                    span,
                };
                self.lower_let_pattern_binds(module, pat, &init_ty, &base, out, span);
            }
            levy_ast::StmtKind::Assign { lhs, op, rhs, span, .. } => {
                let lhs_ast = self.checked.loaded.modules[module].ast.expr(lhs).clone();
                if matches!(lhs_ast, levy_ast::ExprKind::Path { .. }) {
                    if let Resolution::Local(local) = self.checked.resolution(module, lhs) {
                        let lty = self.checked.local(local).ty.clone();
                        self.ensure_local(local.0, span);
                        let lid_stack = self.locals.iter().find(|l| l.id == local.0).and_then(|l| l.stack_id);
                        let saved_dest = self.dest_stack;
                        if lid_stack.is_some() {
                            self.dest_stack = lid_stack;
                        }
                        let r = self.lower_expr_as(module, rhs, &lty);
                        self.dest_stack = saved_dest;
                        let Some(r) = r else { return };
                        let r = self.mark_moved_expr(r);
                        out.push(IrStmt::Assign { local: local.0, op, rhs: r, span });
                        for rid in Self::refinement_ids(&lty) {
                            if !self.refinement_available(rid) { continue; }
                            match self.lower_refinement_pred(rid, local) {
                                Some((cond, text, _, _)) => {
                                    let id = self.add_contract(
                                        &self.current_fn_name.clone(),
                                        text,
                                        span,
                                        IrContractKind::Refinement,
                                        IrCheckGate::Full,
                                    );
                                    out.push(IrStmt::ContractCheck { id, cond, span });
                                }
                                None => {
                                    self.failed = true;
                                    return;
                                }
                            }
                        }
                        return;
                    }
                }
                let lhs_ty = self.checked.node_ty(module, lhs).clone();
                let Some(place) = self.lower_place(module, lhs) else { return };
                let Some(r) = self.lower_expr_as(module, rhs, &lhs_ty) else { return };
                let r = self.mark_moved_expr(r);
                // Keep the computed value, never re-evaluate the destination
                // (in particular an index expression can have side effects).
                let ids = Self::refinement_ids(&lhs_ty);
                let saved_value = (!ids.is_empty()).then(|| {
                    self.new_synthetic_local(place.ty(), "__ref_store", span)
                });
                out.push(IrStmt::AssignPlace { place, op, rhs: r, saved_value, span });
                let Some(tmp) = saved_value else { return };
                let dest_name = self.contract_text(module, lhs);
                for rid in ids {
                    if !self.refinement_available(rid) { continue; }
                    match self.lower_refinement_pred_named(rid, LocalId(tmp), &dest_name) {
                        Some((cond, text, _, _)) => {
                            let id = self.add_contract(
                                &self.current_fn_name.clone(),
                                text,
                                span,
                                IrContractKind::Refinement,
                                IrCheckGate::Full,
                            );
                            out.push(IrStmt::ContractCheck { id, cond, span });
                        }
                        None => {
                            self.failed = true;
                            return;
                        }
                    }
                }
            }
            levy_ast::StmtKind::Expr { expr, .. } => {
                self.lower_stmt_expr(module, expr, out);
            }
            levy_ast::StmtKind::Defer { body, span } => {
                let body_block = match self.checked.loaded.modules[module].ast.kind(body).clone() {
                    levy_ast::NodeKind::Block(_) => self.lower_block(module, body),
                    levy_ast::NodeKind::Stmt(_) => {
                        let mut stmts = Vec::new();
                        self.lower_stmt(module, body, &mut stmts);
                        IrBlock { stmts, tail: None, span, scope_stacks: Vec::new() }
                    }
                    _ => {
                        let mut stmts = Vec::new();
                        if let Some(e) = self.lower_expr(module, body) {
                            stmts.push(IrStmt::Expr { expr: e, span });
                        }
                        IrBlock { stmts, tail: None, span, scope_stacks: Vec::new() }
                    }
                };
                let id = self.next_defer_id;
                self.next_defer_id += 1;
                out.push(IrStmt::Defer { id, body: body_block, span });
            }
            levy_ast::StmtKind::Guard { kind, span } => match kind {
                levy_ast::GuardKind::Let { pat, expr, else_block } => {
                    let scrut = match self.lower_expr(module, expr) {
                        Some(x) => x,
                        None => return,
                    };
                    let scrut_ty = self.checked.node_ty(module, expr).clone();
                    let mut bind_map = HashMap::new();
                    let ipat = match self.lower_pattern(module, pat, &scrut_ty, &mut bind_map) {
                        Some(p) => p,
                        None => return,
                    };
                    let eb = self.lower_block(module, else_block);
                    out.push(IrStmt::Guard { pat: ipat, scrut, else_block: eb, span });
                }
                levy_ast::GuardKind::Expr { cond, else_block, .. } => {
                    let c = match self.lower_expr(module, cond) {
                        Some(x) => x,
                        None => return,
                    };
                    let eb = else_block.map(|b| self.lower_block(module, b));
                    out.push(IrStmt::GuardCond { cond: c, else_block: eb, span });
                }
            },
            levy_ast::StmtKind::Assert { cond, span } => {
                let ast = &self.checked.loaded.modules[module].ast;
                let cspan = ast.span(cond);
                let cond_ir = match self.lower_contract_expr(module, cond) {
                    Some(c) => c,
                    None => return,
                };
                let text = self.contract_text(module, cond);
                let id = self.add_contract(
                    &self.current_fn_name.clone(),
                    text,
                    span,
                    IrContractKind::Assert,
                    IrCheckGate::Assert,
                );
                out.push(IrStmt::Assert { id, cond: cond_ir, span: cspan });
            }
        }
    }

    fn lower_let_pattern_binds(
        &mut self,
        module: usize,
        pat: levy_ast::NodeId,
        ty: &Ty,
        base: &IrExpr,
        out: &mut Vec<IrStmt>,
        span: Span,
    ) {
        let pk = match self.checked.loaded.modules[module].ast.pattern(pat).cloned() {
            Some(p) => p,
            None => return,
        };
        let pspan = self.checked.loaded.modules[module].ast.span(pat);
        match pk {
            levy_ast::PatternKind::Wildcard | levy_ast::PatternKind::Error => {}
            levy_ast::PatternKind::Path { qual, variant, sub } => {
                if variant.is_none() && matches!(sub, levy_ast::PatternSub::None) && qual.len() == 1 {
                    if let Some(lid) = self.local_for_node(module, pat, &qual[0].text, qual[0].span) {
                        self.ensure_local(lid.0, pspan);
                        out.push(IrStmt::Let {
                            local: lid.0,
                            init: Some(base.clone()),
                            span: pspan,
                        });
                    }
                } else {
                    // Struct destructuring `let S { x, y } = value;`.
                    if let (levy_ast::PatternSub::Struct { fields, .. }, Ty::Struct { def, args: sargs }) = (&sub, ty.strip_refined()) {
                        let defc = self.checked.def(*def).clone();
                        if let DefKind::Struct(_info) = defc.kind {
                            let base_ir_ty = base.ty;
                            let Some(agg_ty) = self.ir_type(ty, pspan) else { return };
                            let fields_ir: Vec<IrField> = self.agg_fields(agg_ty).map(|f| f.to_vec()).unwrap_or_default();
                            let _ = base_ir_ty;
                            let flds = self.checked.struct_fields(*def, sargs);
                            for &fpnode in fields {
                                let fpv = match self.checked.loaded.modules[module].ast.kind(fpnode).clone() {
                                    levy_ast::NodeKind::FieldPat(f) => f,
                                    _ => continue,
                                };
                                let Some(finfo) = flds.iter().find(|f| f.name == fpv.name.text) else { continue };
                                let Some(irf) = fields_ir.iter().find(|f| f.name == fpv.name.text) else { continue };
                                let field_expr = IrExpr {
                                    kind: IrExprKind::Field {
                                        base: Box::new(base.clone()),
                                        offset: irf.offset,
                                    },
                                    ty: irf.ty,
                                    span: fpv.span,
                                };
                                if let Some(inner) = fpv.pat {
                                    self.lower_let_pattern_binds(module, inner, &finfo.ty, &field_expr, out, pspan);
                                } else if let Some(lid) = self.local_for_node(module, fpnode, &fpv.name.text, fpv.name.span) {
                                    self.ensure_local(lid.0, fpv.span);
                                    out.push(IrStmt::Let { local: lid.0, init: Some(field_expr), span: fpv.span });
                                }
                            }
                        }
                    }
                }
            }
            levy_ast::PatternKind::Tuple(elems) => {
                let elem_tys = match ty.strip_refined() {
                    Ty::Tuple(ts) => ts.clone(),
                    Ty::Unit => Vec::new(),
                    _ => Vec::new(),
                };
                let base_ty = base.ty;
                let Some(agg_ty) = self.ir_type(ty, pspan) else { return };
                let _ = base_ty;
                for (i, e) in elems.iter().enumerate() {
                    let ety = elem_tys.get(i).cloned().unwrap_or(Ty::Error);
                    let Some((off, irty)) = self.tuple_field_offset(agg_ty, i as u32) else { continue };
                    let field_expr = IrExpr {
                        kind: IrExprKind::Field {
                            base: Box::new(base.clone()),
                            offset: off,
                        },
                        ty: irty,
                        span: pspan,
                    };
                    self.lower_let_pattern_binds(module, *e, &ety, &field_expr, out, span);
                }
            }
            _ => {
                let _ = span;
            }
        }
    }

    fn lower_stmt_expr(&mut self, module: usize, expr: levy_ast::NodeId, out: &mut Vec<IrStmt>) {
        let ast = &self.checked.loaded.modules[module].ast;
        let ek = ast.expr(expr).clone();
        let span = ast.span(expr);
        match ek {
            levy_ast::ExprKind::Return(e) => {
                let saved_dest = self.dest_stack;
                if self.current_fn_has_ret_stack {
                    self.dest_stack = Some(RET_DST_STACK);
                }
                let mut is_nrvo = false;
                if let Some(v) = e {
                    if let levy_ast::ExprKind::Path { qual, .. } = ast.expr(v) {
                        if qual.len() == 1 {
                            if let Resolution::Local(l) = self.checked.resolution(module, v) {
                                if self.current_nrvo_local == Some(l.0) {
                                    is_nrvo = true;
                                }
                            }
                        }
                    }
                }
                let x = match e {
                    Some(v) => {
                        let x = if let Some(ret) = self.current_ret_ty.clone() {
                            self.lower_expr_as(module, v, &ret)
                        } else {
                            self.lower_expr(module, v)
                        };
                        match x {
                            Some(mut x) => {
                                if self.current_fn_has_ret_stack && !is_nrvo && matches!(x.kind, IrExprKind::Local(_)) {
                                    x = IrExpr {
                                        ty: x.ty,
                                        span: x.span,
                                        kind: IrExprKind::Copy { expr: Box::new(x), stack: RET_DST_STACK },
                                    };
                                }
                                Some(x)
                            }
                            None => { self.dest_stack = saved_dest; return; }
                        }
                    }
                    None => None,
                };
                self.dest_stack = saved_dest;
                let x = x.map(|e| self.mark_moved_expr(e));
                out.push(IrStmt::Return { expr: x, span });
            }
            levy_ast::ExprKind::Break(e) => {
                let _ = e;
                out.push(IrStmt::Break { span });
            }
            levy_ast::ExprKind::Continue => out.push(IrStmt::Continue { span }),
            levy_ast::ExprKind::While { let_pat, cond, body, contracts } => {
                if let Some(pat) = let_pat {
                    let c = match self.lower_expr(module, cond) {
                        Some(c) => c,
                        None => return,
                    };
                    let scrut_ty = self.checked.node_ty(module, cond).clone();
                    let mut bind_map = HashMap::new();
                    let ipat = match self.lower_pattern(module, pat, &scrut_ty, &mut bind_map) {
                        Some(p) => p,
                        None => return,
                    };
                    let lc = self.lower_loop_contracts(module, &contracts);
                    let b = self.lower_block(module, body);
                    out.push(IrStmt::WhileLet { pat: ipat, scrut: c, body: b, contracts: lc, span });
                    return;
                }
                let c = match self.lower_expr(module, cond) {
                    Some(c) => c,
                    None => return,
                };
                let lc = self.lower_loop_contracts(module, &contracts);
                let b = self.lower_block(module, body);
                out.push(IrStmt::While { cond: c, body: b, contracts: lc, span });
            }
            levy_ast::ExprKind::Loop { body } => {
                let b = self.lower_block(module, body);
                out.push(IrStmt::Loop { body: b, span });
            }
            levy_ast::ExprKind::For { binding, iter, range_end, body, contracts } => {
                if let Some((end, inclusive)) = range_end {
                    let local_id = self.find_local_by_span(module, &binding.first.text, binding.first.span);
                    let lid = match local_id {
                        Some(l) => l,
                        None if binding.first_wildcard => {
                            let lo_ty = self.checked.node_ty(module, iter).clone();
                            let ity = self.ir_type(&lo_ty, binding.first.span).unwrap_or(IrType::I64);
                            let id = self.new_synthetic_local(ity, "_loop", binding.first.span);
                            levy_sema::types::LocalId(id)
                        }
                        None => {
                            self.not_impl("M5", "for-range loop binding", span);
                            return;
                        }
                    };
                    if self.checked.locals.get(lid.0 as usize).is_some() {
                        self.ensure_local(lid.0, span);
                    }
                    let start = match self.lower_expr(module, iter) {
                        Some(x) => x,
                        None => return,
                    };
                    let end_ir = match self.lower_expr(module, end) {
                        Some(x) => x,
                        None => return,
                    };
                    let start_const = self.const_int(module, iter).and_then(|v| if v >= 0 { Some(v as u64) } else { None });
                    let end_bce = if let Some(v) = self.const_int(module, end) {
                        if v >= 0 { BceEnd::Const(v as u64) } else { BceEnd::Unknown }
                    } else {
                        let ast = &self.checked.loaded.modules[module].ast;
                        if let levy_ast::ExprKind::Field { base, name } = ast.expr(end) {
                            if name.text == "len" {
                                let base_ty = self.checked.node_ty(module, *base).clone();
                                if let Ty::Array { len, .. } = base_ty.strip_refined() {
                                    BceEnd::Const(len.eval().and_then(|v| u64::try_from(v).ok()).unwrap_or(0))
                                } else if let levy_ast::ExprKind::Path { qual, .. } = ast.expr(*base) {
                                    if qual.len() == 1 {
                                        if let Resolution::Local(l) = self.checked.resolution(module, *base) {
                                            BceEnd::LenOfLocal(l.0)
                                        } else { BceEnd::Unknown }
                                    } else { BceEnd::Unknown }
                                } else { BceEnd::Unknown }
                            } else { BceEnd::Unknown }
                        } else { BceEnd::Unknown }
                    };
                    self.bce_loops.push(BceLoop { local: lid.0, start_const, end: end_bce, inclusive });
                    let lc = self.lower_loop_contracts(module, &contracts);
                    let b = self.lower_block(module, body);
                    self.bce_loops.pop();
                    out.push(IrStmt::ForRange {
                        local: lid.0,
                        start,
                        end: end_ir,
                        inclusive,
                        body: b,
                        contracts: lc,
                        span,
                    });
                } else {
                    let iter_ir = match self.lower_expr(module, iter) {
                        Some(x) => x,
                        None => return,
                    };
                    let local = if binding.first_wildcard {
                        None
                    } else {
                        match self.find_local_by_span(module, &binding.first.text, binding.first.span) {
                            Some(l) => { self.ensure_local(l.0, span); Some(l.0) }
                            None => {
                                self.not_impl("M7", "for-each loop binding", binding.first.span);
                                return;
                            }
                        }
                    };
                    let index_local = if let Some(second) = &binding.second {
                        if binding.second_wildcard { None } else {
                            match self.find_local_by_span(module, &second.text, second.span) {
                                Some(l) => { self.ensure_local(l.0, span); Some(l.0) }
                                None => None,
                            }
                        }
                    } else { None };
                    let lc = self.lower_loop_contracts(module, &contracts);
                    let b = self.lower_block(module, body);
                    let by_ref = binding.by_ref || local
                        .and_then(|id| self.locals.iter().find(|l| l.id == id).map(|l| l.ty))
                        .map(|t| matches!(t, IrType::Ref(_)))
                        .unwrap_or(false);
                    out.push(IrStmt::ForEach { local, index_local, iter: iter_ir, body: b, by_ref, contracts: lc, span });
                }
            }
            levy_ast::ExprKind::Block(bnode) => {
                let b = self.lower_block(module, bnode);
                out.extend(b.stmts);
                if let Some(t) = b.tail {
                    out.push(IrStmt::Expr { expr: *t, span });
                }
            }
            levy_ast::ExprKind::If { .. } => {
                if let Some(e) = self.lower_expr(module, expr) {
                    out.push(IrStmt::Expr { expr: e, span });
                }
            }
            _ => {
                if let Some(e) = self.lower_expr(module, expr) {
                    out.push(IrStmt::Expr { expr: e, span });
                }
            }
        }
    }

    fn lower_base_place(
        &mut self,
        module: usize,
        base: levy_ast::NodeId,
        span: Span,
    ) -> Option<(IrPlace, Ty)> {
        let bty = self.checked.node_ty(module, base).clone();
        match bty.strip_refined() {
            Ty::Ref { inner, .. } => {
                let inner_ty = (**inner).clone();
                let ir_inner = self.ir_type(&inner_ty, span)?;
                let ptr = self.lower_expr(module, base)?;
                Some((
                    IrPlace::Deref { base: Box::new(ptr), ty: ir_inner },
                    inner_ty.deref_for_access().clone(),
                ))
            }
            _ => {
                let bp = self.lower_place(module, base)?;
                Some((bp, bty.deref_for_access().clone()))
            }
        }
    }

    fn lower_place(&mut self, module: usize, node: levy_ast::NodeId) -> Option<IrPlace> {
        let ast = &self.checked.loaded.modules[module].ast;
        let ek = ast.expr(node).clone();
        let span = ast.span(node);
        match ek {
            levy_ast::ExprKind::Path { .. } => {
                if let Resolution::Def(defid) = self.checked.resolution(module, node) {
                    if matches!(self.checked.def(defid).kind, DefKind::Global(_)) {
                        let gty = self.checked.node_ty(module, node).clone();
                        let ity = self.ir_type(&gty, span)?;
                        return Some(IrPlace::Global { def_id: defid.0, ty: ity });
                    }
                }
                let Resolution::Local(l) = self.checked.resolution(module, node) else {
                    self.not_impl("M6", "assignment to non-local places", span);
                    return None;
                };
                let lty = self.checked.local(l).ty.clone();
                let ity = self.ir_type(&lty, span)?;
                let lname = self.checked.local(l).name.clone();
                let ldecl = self.checked.local(l).decl_span;
                let lfn = self.checked.local(l).fn_node.map(|n| n.0).unwrap_or(self.current_fn_node);
                self.ensure_local_with_ty(l.0, ity, &lname, ldecl, false, lfn);
                Some(IrPlace::Local(l.0, ity))
            }
            levy_ast::ExprKind::Unary { op: levy_ast::UnaryOp::Deref, expr } => {
                let ptr = self.lower_expr(module, expr)?;
                let fty = self.checked.node_ty(module, node).clone();
                let ity = self.ir_type(&fty, span)?;
                Some(IrPlace::Deref { base: Box::new(ptr), ty: ity })
            }
            levy_ast::ExprKind::Field { base, name } => {
                let (bp, bty) = self.lower_base_place(module, base, span)?;
                let agg_ty = self.ir_type(&bty, span)?;
                let Some(offset) = self.field_offset(agg_ty, &name.text, span) else {
                    self.not_impl("M6", "field access in generated code", span);
                    return None;
                };
                let fty = self.checked.node_ty(module, node).clone();
                let ity = self.ir_type(&fty, span)?;
                Some(IrPlace::Field { base: Box::new(bp), offset, ty: ity })
            }
            levy_ast::ExprKind::TupleIndex { base, index } => {
                let (bp, bty) = self.lower_base_place(module, base, span)?;
                let agg_ty = self.ir_type(&bty, span)?;
                let Some((offset, fity)) = self.tuple_field_offset(agg_ty, index) else {
                    self.not_impl("M6", "tuple indexing in generated code", span);
                    return None;
                };
                Some(IrPlace::TupleIndex { base: Box::new(bp), index, offset, ty: fity })
            }
            levy_ast::ExprKind::Index { base, index } => {
                let raw_bty = self.checked.node_ty(module, base).clone();
                if let Ty::Pool(_) = raw_bty.deref_for_access().strip_refined() {
                    let pool = self.lower_expr(module, base)?;
                    let handle = self.lower_expr(module, index)?;
                    let fty = self.checked.node_ty(module, node).clone();
                    let ity = self.ir_type(&fty, span)?;
                    let (elem_size, _) = self.ir_size_align(ity);
                    return Some(IrPlace::PoolIndex {
                        pool: Box::new(pool),
                        handle: Box::new(handle),
                        elem_size,
                        ty: ity,
                    });
                }
                let (bp, bty) = self.lower_base_place(module, base, span)?;
                let b_ir = self.ir_type(&bty, span)?;
                let info = self.array_like(b_ir)?;
                let idx = self.lower_expr(module, index)?;
                let fty = self.checked.node_ty(module, node).clone();
                let ity = self.ir_type(&fty, span)?;
                let checked = !self.bce_safe_index(module, base, index);
                Some(IrPlace::Index {
                    base: Box::new(bp),
                    index: Box::new(idx),
                    elem_size: info.elem_size,
                    checked,
                    ty: ity,
                })
            }
            _ => {
                self.not_impl("M7", "assignment to this place", span);
                None
            }
        }
    }

    fn zero_expr(&self, ty: IrType, span: Span) -> IrExpr {
        IrExpr { kind: IrExprKind::Zero, ty, span }
    }

    fn lower_expr(&mut self, module: usize, node: levy_ast::NodeId) -> Option<IrExpr> {
        if self.failed {
            return None;
        }
        let ast = &self.checked.loaded.modules[module].ast;
        let ek = ast.expr(node).clone();
        let span = ast.span(node);
        let node_ty = self.checked.node_ty(module, node).clone();
        let ty = self.ir_type(&node_ty, span)?;
        if matches!(node_ty.strip_refined(), Ty::Int(_)) {
            if let Some(v) = self.checked.node_const(module, node).and_then(|c| c.eval()) {
                return Some(IrExpr {
                    kind: IrExprKind::Int(v as u64),
                    ty,
                    span,
                });
            }
        }
        let kind = match ek {
            levy_ast::ExprKind::Error => IrExprKind::Error,
            levy_ast::ExprKind::IntLit { value, .. } => IrExprKind::Int(value),
            levy_ast::ExprKind::FloatLit(v) => IrExprKind::Float(v),
            levy_ast::ExprKind::BoolLit(v) => IrExprKind::Bool(v),
            levy_ast::ExprKind::CharLit(c) => IrExprKind::Char(c),
            levy_ast::ExprKind::StrLit(bytes) => {
                let id = self.intern_string(bytes);
                IrExprKind::Str(id)
            }
            levy_ast::ExprKind::NullLit => {
                if ty == IrType::CPtr {
                    return Some(IrExpr { kind: IrExprKind::Zero, ty, span });
                }
                let agg = match ty {
                    IrType::Agg(i) => i,
                    _ => {
                        self.not_impl("M9", "`null` values in generated code", span);
                        return None;
                    }
                };
                IrExprKind::Null { agg }
            }
            levy_ast::ExprKind::SelfExpr => {
                self.not_impl("M6", "`self` expressions", span);
                return None;
            }
            levy_ast::ExprKind::Path { .. } => match self.checked.resolution(module, node) {
                Resolution::Local(l) => {
                    let id = self.local_remap.get(&l).copied().unwrap_or(l.0);
                    if id == l.0 {
                        self.ensure_local(l.0, span);
                    }
                    IrExprKind::Local(id)
                }
                Resolution::ContractRefDeref(l) => {
                    let id = self.local_remap.get(&l).copied().unwrap_or(l.0);
                    if id == l.0 {
                        self.ensure_local(l.0, span);
                    }
                    IrExprKind::Deref {
                        expr: Box::new(IrExpr {
                            kind: IrExprKind::Local(id),
                            ty: match self.checked.local(l).ty.strip_refined() {
                                Ty::Ref { inner, .. } => self
                                    .ir_type(
                                        &Ty::Ref { is_const: true, inner: inner.clone() },
                                        span,
                                    )
                                    .unwrap_or(IrType::CPtr),
                                _ => IrType::CPtr,
                            },
                            span,
                        }),
                    }
                }
                Resolution::ResultValue => {
                    let id = self.cur_result_local?;
                    IrExprKind::Local(id)
                }
                Resolution::ErrValue => {
                    match self.cur_err_local {
                        Some(id) => IrExprKind::Local(id),
                        None => IrExprKind::Zero,
                    }
                }
                Resolution::EnumVariant { variant, .. } => {
                    let agg = match ty {
                        IrType::Agg(i) => i,
                        _ => {
                            self.not_impl("M6", "enum variant value", span);
                            return None;
                        }
                    };
                    IrExprKind::EnumLit { agg, variant, fields: Vec::new() }
                }
                Resolution::Def(id) => {
                    let def = self.checked.def(id);
                    if let DefKind::Global(g) = &def.kind {
                        if g.kind == levy_ast::BindingKind::Const && ty == IrType::Bool {
                            if let Some(v) = self.checked.node_const(module, node).and_then(|c| c.eval()) {
                                return Some(IrExpr { kind: IrExprKind::Bool(v != 0), ty, span });
                            }
                        }
                        IrExprKind::Global { def_id: id.0 }
                    } else {
                        self.not_impl("M5", "constant values in generated code", span);
                        return None;
                    }
                }
                _ => {
                    self.not_impl("M10", "function values in generated code", span);
                    return None;
                }
            },
            levy_ast::ExprKind::Unary { op, expr } => {
                match op {
                    levy_ast::UnaryOp::Deref => {
                        let e = self.lower_expr(module, expr)?;
                        IrExprKind::Deref { expr: Box::new(e) }
                    }
                    levy_ast::UnaryOp::Addr | levy_ast::UnaryOp::AddrConst => {
                        let place_like = matches!(
                            self.checked.loaded.modules[module].ast.expr(expr),
                            levy_ast::ExprKind::Path { .. }
                                | levy_ast::ExprKind::Field { .. }
                                | levy_ast::ExprKind::TupleIndex { .. }
                                | levy_ast::ExprKind::Index { .. }
                                | levy_ast::ExprKind::Unary { op: levy_ast::UnaryOp::Deref, .. }
                        );
                        if place_like {
                            if let Some(place) = self.lower_place(module, expr) {
                                IrExprKind::AddrOfPlace(place)
                            } else {
                                let e = self.lower_expr(module, expr)?;
                                IrExprKind::AddrOfExpr { expr: Box::new(e) }
                            }
                        } else {
                            let e = self.lower_expr(module, expr)?;
                            IrExprKind::AddrOfExpr { expr: Box::new(e) }
                        }
                    }
                    _ => {
                        let e = self.lower_expr(module, expr)?;
                        IrExprKind::Unary { op, expr: Box::new(e) }
                    }
                }
            }
            levy_ast::ExprKind::Binary { op, lhs, rhs, .. } => {
                if op == levy_ast::BinOp::Coalesce {
                    let l = self.lower_expr(module, lhs)?;
                    let r = self.lower_expr_as(module, rhs, &node_ty)?;
                    return Some(IrExpr {
                        kind: IrExprKind::Coalesce { lhs: Box::new(l), rhs: Box::new(r) },
                        ty,
                        span,
                    });
                }
                let lty = self.checked.node_ty(module, lhs).clone();
                let rty = self.checked.node_ty(module, rhs).clone();
                let mut l = self.lower_expr(module, lhs)?;
                let mut r = self.lower_expr(module, rhs)?;
                if op == levy_ast::BinOp::Eq || op == levy_ast::BinOp::Ne {
                    let ls = lty.strip_refined();
                    let rs = rty.strip_refined();
                    if ls != rs {
                        if matches!(ls, Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. })
                            && matches!(rs, Ty::Slice { .. })
                        {
                            l = self.coerce_to(module, l, &lty, &rty, span)?;
                        } else if matches!(rs, Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. })
                            && matches!(ls, Ty::Slice { .. })
                        {
                            r = self.coerce_to(module, r, &rty, &lty, span)?;
                        }
                    }
                }
                IrExprKind::Binary { op, lhs: Box::new(l), rhs: Box::new(r) }
            }
            levy_ast::ExprKind::Cast { expr, ty: target, kind } => {
                let e = self.lower_expr(module, expr)?;
                let tgt_ty = self.checked.node_ty(module, target).clone();
                let Some(to) = self.ir_type(&tgt_ty, span) else { return None };
                let from = e.ty;
                IrExprKind::Cast {
                    expr: Box::new(e),
                    from,
                    to,
                    mode: if kind == levy_ast::CastKind::Checked { CastMode::As } else { CastMode::AlwaysWrap },
                }
            }
            levy_ast::ExprKind::Call { callee, args } => {
                let res = self.checked.resolution(module, callee);
                let callee_ast = self.checked.loaded.modules[module].ast.expr(callee).clone();
                // `old(expr)` resolves to the entry snapshot local.
                if matches!(res, Resolution::Old)
                    || matches!(&callee_ast, levy_ast::ExprKind::Path { qual, .. }
                        if qual.len() == 1 && qual[0].text == "old")
                {
                    if let Some(&local) = self.old_map.get(&node) {
                        return Some(IrExpr {
                            kind: IrExprKind::Local(local),
                            ty,
                            span,
                        });
                    }
                }
                // `len(a)` builtin call form.
                if let levy_ast::ExprKind::Path { qual, .. } = &callee_ast {
                    if qual.len() == 1 && qual[0].text == "len" && args.len() == 1
                        && !matches!(res, Resolution::Local(_) | Resolution::Def(_))
                    {
                        let b = self.lower_expr(module, args[0])?;
                        return Some(IrExpr {
                            kind: IrExprKind::Len { base: Box::new(b) },
                            ty,
                            span,
                        });
                    }
                }
                // `min(a, b)` / `max(a, b)` intrinsic.
                if let levy_ast::ExprKind::Path { qual, .. } = &callee_ast {
                    if qual.len() == 1
                        && matches!(qual[0].text.as_str(), "min" | "max")
                        && args.len() == 2
                        && !matches!(res, Resolution::Local(_) | Resolution::Def(_))
                    {
                        let lhs = self.lower_expr(module, args[0])?;
                        let rhs = self.lower_expr(module, args[1])?;
                        return Some(IrExpr {
                            kind: IrExprKind::MinMax {
                                is_max: qual[0].text == "max",
                                lhs: Box::new(lhs),
                                rhs: Box::new(rhs),
                            },
                            ty,
                            span,
                        });
                    }
                }
                // `spec fn` calls are inlined into contract/assert expressions.
                if let Resolution::Def(def) = res {
                    let mono = self.checked.mono_info(module, node).cloned();
                    let call_def = mono.as_ref().map(|m| m.def).unwrap_or(def);
                    let is_spec = matches!(
                        self.checked.def(call_def).kind,
                        DefKind::Fn(ref f) if f.purity == Purity::Spec || (self.in_refinement && f.purity == Purity::Pure)
                    );
                    if is_spec {
                        let out = self.inline_spec_call(
                            module,
                            call_def,
                            &args,
                            span,
                            &node_ty,
                        )?;
                        return Some(out);
                    }
                }
                if let levy_ast::ExprKind::Field { base, name } = &callee_ast {
                    // Built-in `Pool.[T].new()`.
                    if name.text == "new" {
                        let ast_ref = &self.checked.loaded.modules[module].ast;
                        if let levy_ast::ExprKind::TypeApply { base: tbase, .. } = ast_ref.expr(*base) {
                            if let levy_ast::ExprKind::Path { qual, .. } = ast_ref.expr(*tbase) {
                                if qual.len() == 1 && qual[0].text == "Pool" {
                                    if let IrType::Agg(aid) = ty {
                                        if let Some(IrAggKind::Pool { elem, elem_size }) =
                                            self.aggregates.get(aid as usize).map(|a| a.kind.clone())
                                        {
                                            let _ = elem;
                                            let stack = self.dest_stack.unwrap_or(self.current_temp_stack);
                                            return Some(IrExpr {
                                                kind: IrExprKind::PoolNew { agg: aid, elem_size, stack },
                                                ty,
                                                span,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let bty = self.checked.node_ty(module, *base).clone();
                    let acc_ty = bty.deref_for_access().clone();
                    if let Ty::Pool(inner) = acc_ty.strip_refined() {
                        let elem_sema = (**inner).clone();
                        let elem_ty = self.ir_type(&elem_sema, span)?;
                        let (elem_size, _) = self.ir_size_align(elem_ty);
                        let pool = self.lower_expr(module, *base)?;
                        let handle_ty = Ty::Handle(Box::new(elem_sema.clone()));
                        let handle_ir = self.ir_type(&handle_ty, span)?;
                        let lower_handle = |this: &mut Self,
                                            module: usize,
                                            args: &[levy_ast::NodeId],
                                            span: Span|
                         -> Option<IrExpr> {
                            match args.first() {
                                Some(a) => this.lower_expr_as(module, *a, &handle_ty),
                                None => Some(this.zero_expr(handle_ir, span)),
                            }
                        };
                        let kind = match name.text.as_str() {
                            "alloc" => {
                                let v = match args.first() {
                                    Some(a) => self.lower_expr_as(module, *a, &elem_sema)?,
                                    None => self.zero_expr(elem_ty, span),
                                };
                                IrExprKind::PoolAlloc {
                                    pool: Box::new(pool),
                                    value: Box::new(v),
                                    elem_size,
                                }
                            }
                            "get" | "get_const" => {
                                let h = lower_handle(self, module, &args, span)?;
                                IrExprKind::PoolGet {
                                    pool: Box::new(pool),
                                    handle: Box::new(h),
                                    elem_size,
                                }
                            }
                            "valid" => {
                                let h = lower_handle(self, module, &args, span)?;
                                IrExprKind::PoolValid {
                                    pool: Box::new(pool),
                                    handle: Box::new(h),
                                    elem_size,
                                }
                            }
                            "free" => {
                                let h = lower_handle(self, module, &args, span)?;
                                IrExprKind::PoolFree {
                                    pool: Box::new(pool),
                                    handle: Box::new(h),
                                    elem_size,
                                }
                            }
                            "try_free" => {
                                let h = lower_handle(self, module, &args, span)?;
                                IrExprKind::PoolTryFree {
                                    pool: Box::new(pool),
                                    handle: Box::new(h),
                                    elem_size,
                                }
                            }
                            "clear" => IrExprKind::PoolClear {
                                pool: Box::new(pool),
                                elem_size,
                            },
                            other => {
                                self.not_impl("M13", &format!("pool method `.{}()`", other), span);
                                return None;
                            }
                        };
                        return Some(IrExpr { kind, ty, span });
                    }
                    if matches!(acc_ty.strip_refined(), Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. }) {
                        if name.text == "len" {
                            let b = self.lower_expr(module, *base)?;
                            return Some(IrExpr {
                                kind: IrExprKind::Len { base: Box::new(b) },
                                ty,
                                span,
                            });
                        }
                        let elem_ty = match acc_ty.strip_refined() {
                            Ty::Array { elem, .. }
                            | Ty::ArraySeq { elem, .. }
                            | Ty::Slice { inner: elem, .. } => (**elem).clone(),
                            _ => Ty::Error,
                        };
                        let b = {
                            let ast = &self.checked.loaded.modules[module].ast;
                            let is_lvalue_place = matches!(
                                ast.expr(*base),
                                levy_ast::ExprKind::Index { .. }
                                    | levy_ast::ExprKind::Field { .. }
                                    | levy_ast::ExprKind::TupleIndex { .. }
                                    | levy_ast::ExprKind::Unary { op: levy_ast::UnaryOp::Deref, .. }
                            );
                            if is_lvalue_place {
                                if let Some(place) = self.lower_place(module, *base) {
                                    let pty = place.ty();
                                    IrExpr {
                                        kind: IrExprKind::PlaceRead(place),
                                        ty: pty,
                                        span,
                                    }
                                } else {
                                    self.lower_expr(module, *base)?
                                }
                            } else {
                                self.lower_expr(module, *base)?
                            }
                        };
                        let kind = match name.text.as_str() {
                            "push" => {
                                let v = match args.first() {
                                    Some(a) => self.lower_expr_as(module, *a, &elem_ty)?,
                                    None => self.zero_expr(ty, span),
                                };
                                IrExprKind::ArrayPush { base: Box::new(b), value: Box::new(v) }
                            }
                            "append" => {
                                let src_ty = Ty::Slice { is_const: true, inner: Box::new(elem_ty) };
                                let v = match args.first() {
                                    Some(a) => self.lower_expr_as(module, *a, &src_ty)?,
                                    None => self.zero_expr(ty, span),
                                };
                                IrExprKind::ArrayAppend { base: Box::new(b), value: Box::new(v) }
                            }
                            "pop" => IrExprKind::ArrayPop { base: Box::new(b) },
                            "pop_n" => {
                                let n = match args.first() {
                                    Some(a) => self.lower_expr_as(module, *a, &Ty::Int(IntTy::I64))?,
                                    None => self.zero_expr(IrType::I64, span),
                                };
                                IrExprKind::ArrayPopN { base: Box::new(b), n: Box::new(n) }
                            }
                            "truncate" => {
                                let n = match args.first() {
                                    Some(a) => self.lower_expr_as(module, *a, &Ty::Int(IntTy::I64))?,
                                    None => self.zero_expr(IrType::I64, span),
                                };
                                IrExprKind::ArrayTruncate { base: Box::new(b), len: Box::new(n) }
                            }
                            "clear" => IrExprKind::ArrayClear { base: Box::new(b) },
                            "reserve" => {
                                let n = match args.first() {
                                    Some(a) => self.lower_expr_as(module, *a, &Ty::Int(IntTy::I64))?,
                                    None => self.zero_expr(IrType::I64, span),
                                };
                                IrExprKind::ArrayReserve { base: Box::new(b), cap: Box::new(n) }
                            }
                            "capacity" => IrExprKind::ArrayCapacity { base: Box::new(b) },
                            "is_empty" => IrExprKind::ArrayIsEmpty { base: Box::new(b) },
                            "index_of" => {
                                let vty = Ty::Ref { is_const: true, inner: Box::new(elem_ty) };
                                let v = match args.first() {
                                    Some(a) => self.lower_expr_as(module, *a, &vty)?,
                                    None => self.zero_expr(IrType::CPtr, span),
                                };
                                IrExprKind::ArrayIndexOf { base: Box::new(b), value: Box::new(v) }
                            }
                            other => {
                                self.not_impl("M8", &format!("array method `.{}()`", other), span);
                                return None;
                            }
                        };
                        return Some(IrExpr { kind, ty, span });
                    }
                }
                // Queue/Sender/Receiver/Thread methods and type-applied queue
                // constructors.
                if let levy_ast::ExprKind::Field { base, name } = &callee_ast {
                    let bty = self.checked.node_ty(module, *base).clone();
                    let acc_ty = bty.deref_for_access().clone();
                    let name_str = name.text.as_str();
                    // Constructors: Queue.[T].new()/bounded(cap), Sender.[T].new()/bounded(cap)
                    if let levy_ast::ExprKind::TypeApply { base: tbase, args: targs } = &self.checked.loaded.modules[module].ast.expr(*base).clone() {
                        if let levy_ast::ExprKind::Path { qual, .. } = self.checked.loaded.modules[module].ast.expr(*tbase).clone() {
                            if qual.len() == 1 && matches!(qual[0].text.as_str(), "Queue" | "Sender" | "Receiver") {
                                let ctor = qual[0].text.clone();
                                let inner_ty = match node_ty.strip_refined() {
                                    Ty::Queue(i) | Ty::Sender(i) | Ty::Receiver(i) => (**i).clone(),
                                    Ty::Tuple(ts) => match ts.first().map(|t| t.strip_refined()) {
                                        Some(Ty::Sender(i)) | Some(Ty::Receiver(i)) => (**i).clone(),
                                        _ => Ty::Error,
                                    },
                                    _ => Ty::Error,
                                };
                                let qty = Ty::Queue(Box::new(inner_ty));
                                let qir = self.ir_type(&qty, span)?;
                                let qid = match qir {
                                    IrType::Queue(id) => id,
                                    _ => 0,
                                };
                                let bounded = if name_str == "bounded" {
                                    match args.first() {
                                        Some(&a) => Some(Box::new(self.lower_expr_as(module, a, &Ty::Int(IntTy::I64))?)),
                                        None => None,
                                    }
                                } else { None };
                                let split = matches!(node_ty.strip_refined(), Ty::Tuple(_));
                                let _ = (ctor, targs, bty, acc_ty);
                                return Some(IrExpr {
                                    kind: IrExprKind::QueueNew { q: qid, bounded, split },
                                    ty,
                                    span,
                                });
                            }
                        }
                    }
                    match acc_ty.strip_refined() {
                        Ty::Queue(inner) | Ty::Sender(inner) | Ty::Receiver(inner) => {
                            let inner = (**inner).clone();
                            let elem = self.ir_type(&inner, span)?;
                            let op = match name_str {
                                "put" | "send" => QueueOpKind::Put,
                                "get" | "recv" => QueueOpKind::Get,
                                "poll" | "try_get" => QueueOpKind::Poll,
                                "get_timeout" | "recv_timeout" => QueueOpKind::GetTimeout,
                                "limit" => QueueOpKind::Limit,
                                "len" => QueueOpKind::Len,
                                "sender" => QueueOpKind::Sender,
                                "receiver" => QueueOpKind::Receiver,
                                "split" => QueueOpKind::Split,
                                "close" => QueueOpKind::Close,
                                _ => {
                                    self.not_impl("M14", &format!("queue method `.{}()`", name_str), span);
                                    return None;
                                }
                            };
                            let base_e = self.lower_expr(module, *base)?;
                            let arg = match op {
                                QueueOpKind::Put => {
                                    match args.first() {
                                        Some(&a) => {
                                            let e = self.lower_expr_as(module, a, &inner)?;
                                            let e = self.mark_moved_expr(e);
                                            Some(Box::new(e))
                                        }
                                        None => None,
                                    }
                                }
                                QueueOpKind::GetTimeout | QueueOpKind::Limit => {
                                    match args.first() {
                                        Some(&a) => Some(Box::new(self.lower_expr_as(module, a, &Ty::Int(IntTy::I64))?)),
                                        None => None,
                                    }
                                }
                                _ => None,
                            };
                            let stack = self.dest_stack.unwrap_or(self.current_temp_stack);
                            return Some(IrExpr {
                                kind: IrExprKind::QueueOp { base: Box::new(base_e), op, arg, elem, stack },
                                ty,
                                span,
                            });
                        }
                        Ty::Thread => {
                            let base_e = self.lower_expr(module, *base)?;
                            let msg = if name_str == "wait_msg" {
                                match args.first() {
                                    Some(&a) => Some(Box::new(self.lower_expr(module, a)?)),
                                    None => None,
                                }
                            } else if name_str != "wait" {
                                self.not_impl("M14", &format!("thread method `.{}()`", name_str), span);
                                return None;
                            } else { None };
                            return Some(IrExpr {
                                kind: IrExprKind::ThreadWait { base: Box::new(base_e), msg },
                                ty,
                                span,
                            });
                        }
                        _ => {}
                    }
                }
                if let levy_ast::ExprKind::TypeApply { base, args: targs } = &callee_ast {
                    let ast = &self.checked.loaded.modules[module].ast;
                    if let levy_ast::ExprKind::Path { qual, .. } = ast.expr(*base) {
                        if qual.len() == 1 && (qual[0].text == "to" || qual[0].text == "wrap") && targs.len() == 1 {
                            let tynode = match ast.kind(targs[0]) {
                                levy_ast::NodeKind::TypeArg(levy_ast::TypeArgKind::Type(t)) => Some(*t),
                                _ => None,
                            };
                            if let Some(tn) = tynode {
                                let target = self.checked.node_ty(module, tn).clone();
                                if let Some(to) = self.ir_type(&target, span) {
                                    if let Some(arg) = args.first() {
                                        let e = self.lower_expr(module, *arg)?;
                                        let from = e.ty;
                                        let mode = if qual[0].text == "to" { CastMode::AlwaysChecked } else { CastMode::AlwaysWrap };
                                        return Some(IrExpr { kind: IrExprKind::Cast { expr: Box::new(e), from, to, mode }, ty: to, span });
                                    }
                                } else {
                                    return None;
                                }
                            }
                        }
                    }
                }
                match res {
                    Resolution::EnumVariant { def, variant } => {
                        let agg = match ty {
                            IrType::Agg(i) => i,
                            _ => {
                                self.not_impl("M6", "enum variant constructor", span);
                                return None;
                            }
                        };
                        let eargs = match node_ty.strip_refined() {
                            Ty::Struct { args, .. } | Ty::Enum { args, .. } => args.clone(),
                            _ => Vec::new(),
                        };
                        let payload_tys: Vec<Ty> = match self.checked.def(def).kind.clone() {
                            DefKind::Enum(_info) => {
                                let vs = self.checked.enum_variants(def, &eargs);
                                match vs.get(variant as usize).map(|v| &v.kind) {
                                    Some(levy_sema::types::VariantKindInfo::Tuple(ts)) => ts.clone(),
                                    _ => Vec::new(),
                                }
                            }
                            _ => Vec::new(),
                        };
                        let mut iargs = Vec::new();
                        for (i, a) in args.iter().enumerate() {
                            let e = if let Some(pt) = payload_tys.get(i) {
                                let v = self.lower_expr_as(module, *a, pt)?;
                                let aspan = self.checked.loaded.modules[module].ast.span(*a);
                                self.wrap_refined_value(module, v, pt, &i.to_string(), aspan)?
                            } else {
                                self.lower_expr(module, *a)?
                            };
                            let e = self.mark_moved_expr(e);
                            iargs.push(e);
                        }
                        IrExprKind::EnumLit { agg, variant, fields: iargs }
                    }
                    Resolution::Def(def) => {
                        let mono = self.checked.mono_info(module, node).cloned();
                        let call_def = mono.as_ref().map(|m| m.def).unwrap_or(def);
                        let d = self.checked.def(call_def);
                        match d.kind.clone() {
                            DefKind::Fn(fn_info) => {
                                let mut iargs = Vec::new();
                                let drop = mono.as_ref().map(|m| m.drop_args.clone()).unwrap_or_default();
                                let mut out_idx = 0usize;
                                for (i, a) in args.iter().enumerate() {
                                    if drop.contains(&(i as u32)) {
                                        continue;
                                    }
                                    if let Some(p) = fn_info.params.get(out_idx) {
                                        let saved = self.dest_stack;
                                        if levy_analysis::type_needs_stack(self.checked, &p.ty) {
                                            // By-value non-fixed argument rvalue is built on a temp stack.
                                            if self.dest_stack.is_none() {
                                                self.dest_stack = Some(self.current_temp_stack);
                                            }
                                        }
                                        let arg = self.lower_expr_as(module, *a, &p.ty);
                                        self.dest_stack = saved;
                                        let arg = arg?;
                                        let arg = self.mark_moved_expr(arg);
                                        iargs.push(arg);
                                    } else {
                                        iargs.push(self.lower_expr(module, *a)?);
                                    }
                                    out_idx += 1;
                                }
                                if let Some(m) = &mono {
                                    for &lid in &m.capture_locals {
                                        let cl = self.checked.local(lid).clone();
                                        let inner = self.ir_type(&cl.ty, span)?;
                                        let lty = self.ensure_local(lid.0, span)?;
                                        let _ = inner;
                                        let refty = self.ir_type(
                                            &Ty::Ref { is_const: false, inner: Box::new(cl.ty.clone()) },
                                            span,
                                        )?;
                                        iargs.push(IrExpr {
                                            kind: IrExprKind::AddrOfPlace(IrPlace::Local(lid.0, lty)),
                                            ty: refty,
                                            span,
                                        });
                                    }
                                    for &lid in &m.forward_capture_locals {
                                        let cl = self.checked.local(lid).clone();
                                        let _ = self.ensure_local(lid.0, span)?;
                                        let refty = self.ir_type(&cl.ty, span)?;
                                        iargs.push(IrExpr {
                                            kind: IrExprKind::Local(lid.0),
                                            ty: refty,
                                            span,
                                        });
                                    }
                                }
                                let dst_stack = if levy_analysis::type_needs_stack(self.checked, &fn_info.ret) {
                                    Some(self.dest_stack.unwrap_or(self.current_temp_stack))
                                } else {
                                    None
                                };
                                IrExprKind::Call { def_id: call_def.0, args: iargs, dst_stack }
                            }
                            _ => {
                                self.not_impl("M6", "struct/enum constructors in generated code", span);
                                return None;
                            }
                        }
                    }
                    Resolution::Builtin(b) => match b {
                        BuiltinKind::Print
                        | BuiltinKind::Println
                        | BuiltinKind::Eprintln => {
                            let mut iargs = Vec::new();
                            let u8_slice = Ty::Slice { is_const: true, inner: Box::new(Ty::Int(levy_sema::types::IntTy::U8)) };
                            for (i, a) in args.iter().enumerate() {
                                if i == 0 {
                                    iargs.push(self.lower_expr_as(module, *a, &u8_slice)?);
                                } else {
                                    iargs.push(self.lower_expr(module, *a)?);
                                }
                            }
                            IrExprKind::Builtin { kind: b, args: iargs, stack: 0 }
                        }
                        BuiltinKind::Str => {
                            let mut iargs = Vec::new();
                            for a in args {
                                iargs.push(self.lower_expr(module, a)?);
                            }
                            let stack = self.dest_stack.unwrap_or(self.current_temp_stack);
                            IrExprKind::Builtin { kind: b, args: iargs, stack }
                        }
                        BuiltinKind::Format => {
                            let mut iargs = Vec::new();
                            let u8_dyn = Ty::ArraySeq {
                                elem: Box::new(Ty::Int(IntTy::U8)),
                                kind: SeqKindTy::Grow,
                            };
                            let out_ty = Ty::Ref { is_const: false, inner: Box::new(u8_dyn) };
                            for (i, a) in args.iter().enumerate() {
                                if i == 0 {
                                    iargs.push(self.lower_expr_as(module, *a, &out_ty)?);
                                } else {
                                    iargs.push(self.lower_expr(module, *a)?);
                                }
                            }
                            IrExprKind::Builtin { kind: b, args: iargs, stack: 0 }
                        }
                        BuiltinKind::Abort | BuiltinKind::Exit => {
                            let mut iargs = Vec::new();
                            for a in args {
                                iargs.push(self.lower_expr(module, a)?);
                            }
                            IrExprKind::Builtin { kind: b, args: iargs, stack: 0 }
                        }
                        BuiltinKind::IoReadFile => {
                            let u8_slice = Ty::Slice { is_const: true, inner: Box::new(Ty::Int(IntTy::U8)) };
                            let u8_dyn = Ty::ArraySeq {
                                elem: Box::new(Ty::Int(IntTy::U8)),
                                kind: SeqKindTy::Grow,
                            };
                            let out_ty = Ty::Ref { is_const: false, inner: Box::new(u8_dyn) };
                            let mut iargs = Vec::new();
                            for (i, a) in args.iter().enumerate() {
                                if i == 0 {
                                    iargs.push(self.lower_expr_as(module, *a, &u8_slice)?);
                                } else if i == 1 {
                                    iargs.push(self.lower_expr_as(module, *a, &out_ty)?);
                                } else {
                                    iargs.push(self.lower_expr(module, *a)?);
                                }
                            }
                            IrExprKind::Builtin { kind: b, args: iargs, stack: 0 }
                        }
                        BuiltinKind::IoWriteFile | BuiltinKind::IoAppendFile => {
                            let u8_slice = Ty::Slice { is_const: true, inner: Box::new(Ty::Int(IntTy::U8)) };
                            let mut iargs = Vec::new();
                            for (i, a) in args.iter().enumerate() {
                                if i < 2 {
                                    iargs.push(self.lower_expr_as(module, *a, &u8_slice)?);
                                } else {
                                    iargs.push(self.lower_expr(module, *a)?);
                                }
                            }
                            IrExprKind::Builtin { kind: b, args: iargs, stack: 0 }
                        }
                        BuiltinKind::IoReadLine => {
                            let u8_dyn = Ty::ArraySeq {
                                elem: Box::new(Ty::Int(IntTy::U8)),
                                kind: SeqKindTy::Grow,
                            };
                            let out_ty = Ty::Ref { is_const: false, inner: Box::new(u8_dyn) };
                            let mut iargs = Vec::new();
                            for (i, a) in args.iter().enumerate() {
                                if i == 0 {
                                    iargs.push(self.lower_expr_as(module, *a, &out_ty)?);
                                } else {
                                    iargs.push(self.lower_expr(module, *a)?);
                                }
                            }
                            IrExprKind::Builtin { kind: b, args: iargs, stack: 0 }
                        }
                        BuiltinKind::StrParseF64 => {
                            let u8_slice = Ty::Slice { is_const: true, inner: Box::new(Ty::Int(IntTy::U8)) };
                            let f64_out = Ty::Ref {
                                is_const: false,
                                inner: Box::new(Ty::Float(levy_sema::types::FloatTy::F64)),
                            };
                            let mut iargs = Vec::new();
                            for (i, a) in args.iter().enumerate() {
                                if i == 0 {
                                    iargs.push(self.lower_expr_as(module, *a, &u8_slice)?);
                                } else if i == 1 {
                                    iargs.push(self.lower_expr_as(module, *a, &f64_out)?);
                                } else {
                                    iargs.push(self.lower_expr(module, *a)?);
                                }
                            }
                            IrExprKind::Builtin { kind: b, args: iargs, stack: 0 }
                        }
                        BuiltinKind::ThreadHardwareThreads | BuiltinKind::ThreadSleepMs => {
                            let mut iargs = Vec::new();
                            for a in args {
                                iargs.push(self.lower_expr(module, a)?);
                            }
                            IrExprKind::Builtin { kind: b, args: iargs, stack: 0 }
                        }
                        BuiltinKind::Some => {
                            let inner_ty = match node_ty.strip_refined() {
                                Ty::Optional(inner) => (**inner).clone(),
                                _ => Ty::Error,
                            };
                            let v = match args.first() {
                                Some(a) => {
                                    let x = self.lower_expr_as(module, *a, &inner_ty)?;
                                    let aspan = self.checked.loaded.modules[module].ast.span(*a);
                                    self.wrap_refined_value(module, x, &inner_ty, "value", aspan)?
                                }
                                None => self.zero_expr(IrType::Unit, span),
                            };
                            let agg = match ty {
                                IrType::Agg(i) => i,
                                _ => {
                                    self.not_impl("M9", "optional constructor", span);
                                    return None;
                                }
                            };
                            IrExprKind::Some { agg, value: Box::new(v) }
                        }
                        BuiltinKind::Ok | BuiltinKind::Err => {
                            let (want_ty, is_ok) = match node_ty.strip_refined() {
                                Ty::ErrorUnion(ok, err) => {
                                    if b == BuiltinKind::Ok {
                                        ((**ok).clone(), true)
                                    } else {
                                        ((**err).clone(), false)
                                    }
                                }
                                _ => (Ty::Error, true),
                            };
                            let v = match args.first() {
                                Some(a) => {
                                    let x = self.lower_expr_as(module, *a, &want_ty)?;
                                    let aspan = self.checked.loaded.modules[module].ast.span(*a);
                                    self.wrap_refined_value(module, x, &want_ty, "value", aspan)?
                                }
                                None => self.zero_expr(IrType::Unit, span),
                            };
                            let agg = match ty {
                                IrType::Agg(i) => i,
                                _ => {
                                    self.not_impl("M9", "error-union constructor", span);
                                    return None;
                                }
                            };
                            if is_ok {
                                IrExprKind::Ok { agg, value: Box::new(v) }
                            } else {
                                IrExprKind::Err { agg, value: Box::new(v) }
                            }
                        }
                    },
                    _ => {
                        if matches!(callee_ast, levy_ast::ExprKind::Field { .. }) {
                            self.not_impl("M6", "method calls in generated code", span);
                        } else {
                            self.not_impl("M10", "indirect/closure calls in generated code", span);
                        }
                        return None;
                    }
                }
            }
            levy_ast::ExprKind::Field { base, name } => {
                if let Resolution::EnumVariant { variant, .. } = self.checked.resolution(module, node) {
                    let agg = match ty {
                        IrType::Agg(i) => i,
                        _ => {
                            self.not_impl("M6", "enum variant value", span);
                            return None;
                        }
                    };
                    IrExprKind::EnumLit { agg, variant, fields: Vec::new() }
                } else {
                    let bty = self.checked.node_ty(module, base).clone();
                    let acc_ty = bty.deref_for_access().clone();
                    if name.text == "len"
                        && matches!(
                            acc_ty.strip_refined(),
                            Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. }
                        )
                    {
                        let b = self.lower_expr(module, base)?;
                        IrExprKind::Len { base: Box::new(b) }
                    } else if matches!(bty.strip_refined(), Ty::Ref { .. }) {
                        let Some(place) = self.lower_place(module, node) else {
                            self.not_impl("M8", "field access through reference", span);
                            return None;
                        };
                        IrExprKind::PlaceRead(place)
                    } else {
                        let b = self.lower_expr(module, base)?;
                        let agg_ty = self.ir_type(&bty, span)?;
                        let Some(offset) = self.field_offset(agg_ty, &name.text, span) else {
                            self.not_impl("M6", "field access in generated code", span);
                            return None;
                        };
                        IrExprKind::Field { base: Box::new(b), offset }
                    }
                }
            }
            levy_ast::ExprKind::TupleIndex { base, index } => {
                let bty0 = self.checked.node_ty(module, base).clone();
                if matches!(bty0.strip_refined(), Ty::Ref { .. }) {
                    let Some(place) = self.lower_place(module, node) else {
                        self.not_impl("M8", "tuple access through reference", span);
                        return None;
                    };
                    IrExprKind::PlaceRead(place)
                } else {
                    let b = self.lower_expr(module, base)?;
                    let bty = self.checked.node_ty(module, base).clone();
                    let agg_ty = self.ir_type(&bty, span)?;
                    let Some((offset, _)) = self.tuple_field_offset(agg_ty, index) else {
                        self.not_impl("M6", "tuple indexing in generated code", span);
                        return None;
                    };
                    IrExprKind::Field { base: Box::new(b), offset }
                }
            }
            levy_ast::ExprKind::Index { base, index } => {
                let bty0 = self.checked.node_ty(module, base).clone();
                if matches!(bty0.deref_for_access().strip_refined(), Ty::Pool(_)) {
                    let Some(place) = self.lower_place(module, node) else {
                        self.not_impl("M13", "pool index", span);
                        return None;
                    };
                    IrExprKind::PlaceRead(place)
                } else if matches!(bty0.strip_refined(), Ty::Ref { .. }) {
                    let Some(place) = self.lower_place(module, node) else {
                        self.not_impl("M8", "index through reference", span);
                        return None;
                    };
                    IrExprKind::PlaceRead(place)
                } else {
                    let b = self.lower_expr(module, base)?;
                    let idx = self.lower_expr(module, index)?;
                    let checked = !self.bce_safe_index(module, base, index);
                    IrExprKind::Index { base: Box::new(b), index: Box::new(idx), checked }
                }
            }
            levy_ast::ExprKind::Slice { base, lo, hi, inclusive } => {
                let b = self.lower_expr(module, base)?;
                let lo = match lo {
                    Some(n) => Some(Box::new(self.lower_expr(module, n)?)),
                    None => None,
                };
                let hi = match hi {
                    Some(n) => Some(Box::new(self.lower_expr(module, n)?)),
                    None => None,
                };
                IrExprKind::SliceExpr { base: Box::new(b), lo, hi, inclusive }
            }
            levy_ast::ExprKind::Try(inner) => {
                let e = self.lower_expr(module, inner)?;
                IrExprKind::Try { expr: Box::new(e) }
            }
            levy_ast::ExprKind::Bang(inner) => {
                let e = self.lower_expr(module, inner)?;
                IrExprKind::Bang { expr: Box::new(e) }
            }
            levy_ast::ExprKind::TypeApply { .. } => {
                self.not_impl("M10", "generic value application in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Closure { .. } => {
                self.not_impl("M10", "closures in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Quant { is_forall, var, lo, hi, hi_inclusive, body } => {
                let Some(lid) = self.find_local_by_span(module, &var.text, var.span) else {
                    self.not_impl("M11", "quantifier variable", var.span);
                    return None;
                };
                self.ensure_local(lid.0, var.span);
                let lo_e = self.lower_expr(module, lo)?;
                let hi_e = self.lower_expr(module, hi)?;
                let body_ty = self.checked.node_ty(module, body).clone();
                let body_e = self.lower_expr(module, body)?;
                let body_e = self.coerce_to(module, body_e, &body_ty, &Ty::Bool, span)?;
                IrExprKind::Quant {
                    is_forall,
                    var: lid.0,
                    lo: Box::new(lo_e),
                    hi: Box::new(hi_e),
                    hi_inclusive,
                    body: Box::new(body_e),
                }
            }
            levy_ast::ExprKind::If { let_pat, cond, then_block, else_branch } => {
                if let Some(pat) = let_pat {
                    return self.lower_if_let(module, pat, cond, then_block, else_branch, ty, span);
                }
                let c = self.lower_expr(module, cond)?;
                let tb = self.lower_block(module, then_block);
                let eb = match else_branch {
                    Some(e) => {
                        let ast_e = self.checked.loaded.modules[module].ast.kind(e).clone();
                        if matches!(ast_e, levy_ast::NodeKind::Block(_)) {
                            let b = self.lower_block(module, e);
                            let bty = self.block_expr_ty(module, e);
                            let ity = self.ir_type(&bty, span).unwrap_or(IrType::Unit);
                            Some(Box::new(IrExpr {
                                span: self.checked.loaded.modules[module].ast.span(e),
                                ty: ity,
                                kind: IrExprKind::Block(b),
                            }))
                        } else {
                            let ir = self.lower_expr(module, e)?;
                            Some(Box::new(ir))
                        }
                    }
                    None => None,
                };
                IrExprKind::If { cond: Box::new(c), then_block: tb, else_branch: eb }
            }
            levy_ast::ExprKind::Match { scrut, arms } => {
                self.lower_match(module, scrut, &arms, ty, span)?
            }
            levy_ast::ExprKind::While { .. } => {
                self.not_impl("M5", "`while` used as a value", span);
                return None;
            }
            levy_ast::ExprKind::For { .. } => {
                self.not_impl("M7", "`for` used as a value", span);
                return None;
            }
            levy_ast::ExprKind::Loop { .. } => {
                self.not_impl("M5", "`loop` used as a value", span);
                return None;
            }
            levy_ast::ExprKind::Block(b) => {
                let blk = self.lower_block(module, b);
                IrExprKind::Block(blk)
            }
            levy_ast::ExprKind::Return(v) => {
                let saved_dest = self.dest_stack;
                if self.current_fn_has_ret_stack {
                    self.dest_stack = Some(RET_DST_STACK);
                }
                let mut is_nrvo = false;
                if let Some(vv) = v {
                    if let levy_ast::ExprKind::Path { qual, .. } =
                        self.checked.loaded.modules[module].ast.expr(vv)
                    {
                        if qual.len() == 1 {
                            if let Resolution::Local(l) = self.checked.resolution(module, vv) {
                                if self.current_nrvo_local == Some(l.0) {
                                    is_nrvo = true;
                                }
                            }
                        }
                    }
                }
                let x = match v {
                    Some(v) => {
                        let r = if let Some(ret) = self.current_ret_ty.clone() {
                            self.lower_expr_as(module, v, &ret)
                        } else {
                            self.lower_expr(module, v)
                        };
                        match r {
                            Some(mut e) => {
                                if self.current_fn_has_ret_stack
                                    && !is_nrvo
                                    && matches!(e.kind, IrExprKind::Local(_))
                                {
                                    e = IrExpr {
                                        ty: e.ty,
                                        span: e.span,
                                        kind: IrExprKind::Copy {
                                            expr: Box::new(e),
                                            stack: RET_DST_STACK,
                                        },
                                    };
                                }
                                Some(Box::new(e))
                            }
                            None => None,
                        }
                    }
                    None => None,
                };
                self.dest_stack = saved_dest;
                let x = x.map(|e| Box::new(self.mark_moved_expr(*e)));
                IrExprKind::JumpReturn { expr: x }
            }
            levy_ast::ExprKind::Bail { expr, target, target_span } => {
                let def = match self.checked.resolution(module, node) {
                    Resolution::Def(d) => d,
                    _ => {
                        self.not_impl("M9", "`bail ... to`", span);
                        return None;
                    }
                };
                let target_ret = match self.checked.def(def).kind.clone() {
                    DefKind::Fn(f) => f.ret,
                    _ => {
                        let _ = (target, target_span);
                        return None;
                    }
                };
                let e = self.lower_expr_as(module, expr, &target_ret)?;
                IrExprKind::Bail { target_id: def.0 + 1, expr: Box::new(e) }
            }
            levy_ast::ExprKind::Break(_) => IrExprKind::JumpBreak,
            levy_ast::ExprKind::Continue => IrExprKind::JumpContinue,
            levy_ast::ExprKind::StructLit { qual, args, fields, rest } => {
                let _ = &args;
                self.lower_struct_lit(module, node, &qual, &fields, rest, &node_ty, ty, span)?
            }
            levy_ast::ExprKind::Tuple(elems) => {
                if ty == IrType::Unit {
                    IrExprKind::Zero
                } else {
                    let mut fs = Vec::new();
                    let elem_tys = match node_ty.strip_refined() {
                        Ty::Tuple(ts) => ts.clone(),
                        _ => Vec::new(),
                    };
                    for (i, &e) in elems.iter().enumerate() {
                        if let Some(et) = elem_tys.get(i) {
                            let v = self.lower_expr_as(module, e, et)?;
                            let dname = format!("{}", i);
                            let espan = self.checked.loaded.modules[module].ast.span(e);
                            fs.push(self.wrap_refined_value(module, v, et, &dname, espan)?);
                        } else {
                            fs.push(self.lower_expr(module, e)?);
                        }
                    }
                    let agg = match ty {
                        IrType::Agg(i) => i,
                        _ => {
                            self.not_impl("M6", "tuple values", span);
                            return None;
                        }
                    };
                    IrExprKind::AggregateLit { agg, fields: fs }
                }
            }
            levy_ast::ExprKind::ArrayLit(elems) => {
                self.lower_array_lit(module, node, &elems, &node_ty, ty, span)?
            }
            levy_ast::ExprKind::Builtin(b) => {
                match b {
                    levy_ast::Builtin::Default { .. } => IrExprKind::Zero,
                    levy_ast::Builtin::Copy(inner) => {
                        let e = self.lower_expr(module, inner)?;
                        let stack = self.dest_stack.unwrap_or(self.current_temp_stack);
                        IrExprKind::Copy { expr: Box::new(e), stack }
                    }
                    levy_ast::Builtin::Sizeof(t) => {
                        let t_sema = self.checked.node_ty(module, t).clone();
                        let ity = self.ir_type(&t_sema, span)?;
                        let sz = if let Some(info) = self.array_like(ity) {
                            match info.kind {
                                ArrayLikeKind::Fixed(n) => info.elem_size.saturating_mul(n),
                                ArrayLikeKind::Bounded { cap, len_size } => {
                                    len_size.saturating_add(info.elem_size.saturating_mul(cap))
                                }
                                ArrayLikeKind::Slice => 16,
                                ArrayLikeKind::DynArray { .. } => 32,
                            }
                        } else {
                            self.ir_size_align(ity).0
                        };
                        IrExprKind::Sizeof(sz)
                    }
                    levy_ast::Builtin::Spawn { contained, func, type_args, args } => {
                        let _ = (func, type_args);
                        let def_id = match self.checked.resolution(module, node) {
                            Resolution::Def(d) => d.0,
                            _ => {
                                self.not_impl("M14", "`spawn` target resolution", span);
                                return None;
                            }
                        };
                        let params = match self.checked.def(levy_sema::types::DefId(def_id)).kind.clone() {
                            DefKind::Fn(f) => f.params,
                            _ => {
                                self.not_impl("M14", "`spawn` target function", span);
                                return None;
                            }
                        };
                        let mut iargs = Vec::new();
                        for (i, a) in args.iter().enumerate() {
                            let e = if let Some(p) = params.get(i) {
                                self.lower_expr_as(module, *a, &p.ty)?
                            } else {
                                self.lower_expr(module, *a)?
                            };
                            let e = self.mark_moved_expr(e);
                            iargs.push(e);
                        }
                        IrExprKind::Spawn { def_id, contained, args: iargs }
                    }
                }
            }
        };
        Some(IrExpr { kind, ty, span })
    }

    fn block_expr_ty(&self, module: usize, bnode: levy_ast::NodeId) -> Ty {
        if let Some(b) = self.checked.loaded.modules[module].ast.block(bnode) {
            if let Some(t) = b.tail {
                let t = self.checked.node_ty(module, t).clone();
                if !t.is_error() {
                    return t;
                }
            }
        }
        let t = self.checked.node_ty(module, bnode).clone();
        if !t.is_error() {
            t
        } else {
            Ty::Unit
        }
    }

    fn lower_if_let(
        &mut self,
        module: usize,
        pat: levy_ast::NodeId,
        cond: levy_ast::NodeId,
        then_block: levy_ast::NodeId,
        else_branch: Option<levy_ast::NodeId>,
        ty: IrType,
        span: Span,
    ) -> Option<IrExpr> {
        let scrut = self.lower_expr(module, cond)?;
        let scrut_ty = self.checked.node_ty(module, cond).clone();
        let mut bind_map = HashMap::new();
        let ipat = self.lower_pattern(module, pat, &scrut_ty, &mut bind_map)?;
        let tb = self.lower_block(module, then_block);
        let tb_ty = self.block_expr_ty(module, then_block);
        let tb_ir_ty = self.ir_type(&tb_ty, span).unwrap_or(IrType::Unit);
        let then_expr = IrExpr {
            kind: IrExprKind::Block(tb),
            ty: tb_ir_ty,
            span,
        };
        let else_expr = if let Some(eb) = else_branch {
            let eka = self.checked.loaded.modules[module].ast.expr(eb).clone();
            if matches!(eka, levy_ast::ExprKind::If { .. }) {
                self.lower_expr(module, eb)?
            } else {
                let blk = self.lower_block(module, eb);
                let bty = self.block_expr_ty(module, eb);
                let ity = self.ir_type(&bty, span).unwrap_or(IrType::Unit);
                IrExpr { kind: IrExprKind::Block(blk), ty: ity, span }
            }
        } else {
            IrExpr {
                kind: IrExprKind::Block(IrBlock { stmts: Vec::new(), tail: None, span, scope_stacks: Vec::new() }),
                ty: IrType::Unit,
                span,
            }
        };
        let arms = vec![
            IrArm { pat: ipat, guard: None, body: then_expr, span },
            IrArm { pat: IrPattern::Wildcard, guard: None, body: else_expr, span },
        ];
        Some(IrExpr {
            kind: IrExprKind::Match { scrut: Box::new(scrut), arms },
            ty,
            span,
        })
    }

    fn lower_match(
        &mut self,
        module: usize,
        scrut_ast: levy_ast::NodeId,
        arms: &[levy_ast::NodeId],
        _ty: IrType,
        _span: Span,
    ) -> Option<IrExprKind> {
        let scrut = self.lower_expr(module, scrut_ast)?;
        let scrut_ty = self.checked.node_ty(module, scrut_ast).clone();
        let mut out_arms = Vec::new();
        for &arm_id in arms {
            let arm = match self.checked.loaded.modules[module].ast.kind(arm_id).clone() {
                levy_ast::NodeKind::MatchArm(a) => a,
                _ => continue,
            };
            let mut bind_map: HashMap<String, LocalId> = HashMap::new();
            let pat_ast = self.checked.loaded.modules[module].ast.pattern(arm.pat).cloned();
            if let Some(levy_ast::PatternKind::Or(alts)) = pat_ast {
                for (i, alt) in alts.iter().enumerate() {
                    let ipat = if i == 0 {
                        self.lower_pattern(module, *alt, &scrut_ty, &mut bind_map)?
                    } else {
                        self.lower_pattern(module, *alt, &scrut_ty, &mut bind_map)?
                    };
                    let guard = match arm.guard {
                        Some(g) => Some(self.lower_expr(module, g)?),
                        None => None,
                    };
                    let body = self.lower_expr(module, arm.body)?;
                    out_arms.push(IrArm { pat: ipat, guard, body, span: arm.span });
                }
            } else {
                let ipat = self.lower_pattern(module, arm.pat, &scrut_ty, &mut bind_map)?;
                let guard = match arm.guard {
                    Some(g) => Some(self.lower_expr(module, g)?),
                    None => None,
                };
                let body = self.lower_expr(module, arm.body)?;
                out_arms.push(IrArm { pat: ipat, guard, body, span: arm.span });
            }
        }
        Some(IrExprKind::Match { scrut: Box::new(scrut), arms: out_arms })
    }

    fn lower_pattern(
        &mut self,
        module: usize,
        pat: levy_ast::NodeId,
        ty: &Ty,
        bind_map: &mut HashMap<String, LocalId>,
    ) -> Option<IrPattern> {
        let pk = self.checked.loaded.modules[module].ast.pattern(pat).cloned()?;
        let pspan = self.checked.loaded.modules[module].ast.span(pat);
        Some(match pk {
            levy_ast::PatternKind::Error => IrPattern::Wildcard,
            levy_ast::PatternKind::Wildcard => IrPattern::Wildcard,
            levy_ast::PatternKind::Null => IrPattern::Null,
            levy_ast::PatternKind::Bool(b) => IrPattern::Bool(b),
            levy_ast::PatternKind::IntRange { start, end, inclusive } => {
                let s = if start.neg { -(start.value as i128) } else { start.value as i128 };
                let e = end.map(|x| if x.neg { -(x.value as i128) } else { x.value as i128 });
                IrPattern::IntRange { start: s, end: e, inclusive }
            }
            levy_ast::PatternKind::CharRange { start, end, inclusive } => {
                IrPattern::IntRange {
                    start: start as i128,
                    end: end.map(|x| x as i128),
                    inclusive,
                }
            }
            levy_ast::PatternKind::Str(bytes) => IrPattern::Str(self.intern_string(bytes)),
            levy_ast::PatternKind::Tuple(elems) => {
                let elem_tys = match ty.strip_refined() {
                    Ty::Tuple(ts) => ts.clone(),
                    _ => Vec::new(),
                };
                let mut ps = Vec::new();
                for (i, e) in elems.iter().enumerate() {
                    let et = elem_tys.get(i).cloned().unwrap_or(Ty::Error);
                    ps.push(self.lower_pattern(module, *e, &et, bind_map)?);
                }
                IrPattern::Tuple(ps)
            }
            levy_ast::PatternKind::Or(alts) => {
                let mut ps = Vec::new();
                for alt in alts.iter() {
                    ps.push(self.lower_pattern(module, *alt, ty, bind_map)?);
                }
                IrPattern::Or(ps)
            }
            levy_ast::PatternKind::Path { qual, variant, sub } => {
                if variant.is_none() && matches!(sub, levy_ast::PatternSub::None) && qual.len() == 1 {
                    let name = qual[0].text.clone();
                    let lid = if let Some(l) = bind_map.get(&name).copied() {
                        l
                    } else if let Some(l) = self.local_for_node(module, pat, &name, qual[0].span) {
                        bind_map.insert(name.clone(), l);
                        l
                    } else {
                        self.not_impl("M6", "pattern binding in generated code", pspan);
                        return None;
                    };
                    self.ensure_local(lid.0, pspan);
                    IrPattern::Bind { local: lid.0, inner: None }
                } else {
                    match ty.strip_refined() {
                        Ty::Enum { def, .. } => {
                            let defc = self.checked.def(*def).clone();
                            let info = match defc.kind {
                                DefKind::Enum(e) => e,
                                _ => return None,
                            };
                            let vname = variant
                                .as_ref()
                                .map(|n| n.text.clone())
                                .or_else(|| qual.last().map(|n| n.text.clone()))
                                .unwrap_or_default();
                            let resolved_vname = if info.variants.iter().any(|v| v.name == vname) {
                                vname
                            } else if variant.is_none() {
                                qual.last().map(|n| n.text.clone()).unwrap_or_default()
                            } else {
                                vname
                            };
                            let Some(vi) = info.variants.iter().position(|v| v.name == resolved_vname) else {
                                return None;
                            };
                            let mut fields = Vec::new();
                            match &info.variants[vi].kind {
                                levy_sema::types::VariantKindInfo::Unit => {}
                                levy_sema::types::VariantKindInfo::Tuple(tys) => {
                                    let ps = match &sub {
                                        levy_ast::PatternSub::Tuple(ps) => ps.clone(),
                                        _ => Vec::new(),
                                    };
                                    for (i, pt) in tys.iter().enumerate() {
                                        if let Some(&p) = ps.get(i) {
                                            fields.push(self.lower_pattern(module, p, pt, bind_map)?);
                                        } else {
                                            fields.push(IrPattern::Wildcard);
                                        }
                                    }
                                }
                                levy_sema::types::VariantKindInfo::Struct(fs) => {
                                    let fpat_nodes = match &sub {
                                        levy_ast::PatternSub::Struct { fields, .. } => fields.clone(),
                                        _ => Vec::new(),
                                    };
                                    for f in fs {
                                        let mut found = None;
                                        for &fpnode in &fpat_nodes {
                                            if let levy_ast::NodeKind::FieldPat(fpv) =
                                                self.checked.loaded.modules[module].ast.kind(fpnode).clone()
                                            {
                                                if fpv.name.text == f.name {
                                                    found = Some((fpnode, fpv));
                                                    break;
                                                }
                                            }
                                        }
                                        if let Some((fpnode, fpv)) = found {
                                            if let Some(inner) = fpv.pat {
                                                fields.push(self.lower_pattern(module, inner, &f.ty, bind_map)?);
                                            } else {
                                                let name = fpv.name.text.clone();
                                                let lid = if let Some(l) = bind_map.get(&name).copied() {
                                                    l
                                                } else if let Some(l) = self.local_for_node(module, fpnode, &name, fpv.name.span) {
                                                    bind_map.insert(name, l);
                                                    l
                                                } else {
                                                    fields.push(IrPattern::Wildcard);
                                                    continue;
                                                };
                                                self.ensure_local(lid.0, pspan);
                                                fields.push(IrPattern::Bind { local: lid.0, inner: None });
                                            }
                                        } else {
                                            fields.push(IrPattern::Wildcard);
                                        }
                                    }
                                }
                            }
                            IrPattern::Enum { variant: vi as u32, fields }
                        }
                        Ty::Optional(inner) => {
                            let name = variant
                                .as_ref()
                                .map(|n| n.text.as_str())
                                .or_else(|| qual.last().map(|n| n.text.as_str()))
                                .unwrap_or("");
                            if name != "Some" {
                                return None;
                            }
                            let inner_ty = (**inner).clone();
                            let inner_pat = match &sub {
                                levy_ast::PatternSub::Tuple(ps) => ps.first().copied(),
                                _ => None,
                            };
                            let ip = match inner_pat {
                                Some(p) => self.lower_pattern(module, p, &inner_ty, bind_map)?,
                                None => IrPattern::Wildcard,
                            };
                            IrPattern::Some(Box::new(ip))
                        }
                        Ty::ErrorUnion(ok, err) => {
                            let name = variant
                                .as_ref()
                                .map(|n| n.text.as_str())
                                .or_else(|| qual.last().map(|n| n.text.as_str()))
                                .unwrap_or("");
                            let is_ok = match name {
                                "Ok" => true,
                                "Err" => false,
                                _ => return None,
                            };
                            let inner_ty = if is_ok { (**ok).clone() } else { (**err).clone() };
                            let inner_pat = match &sub {
                                levy_ast::PatternSub::Tuple(ps) => ps.first().copied(),
                                _ => None,
                            };
                            let ip = match inner_pat {
                                Some(p) => self.lower_pattern(module, p, &inner_ty, bind_map)?,
                                None => IrPattern::Wildcard,
                            };
                            if is_ok {
                                IrPattern::Ok(Box::new(ip))
                            } else {
                                IrPattern::Err(Box::new(ip))
                            }
                        }
                        Ty::Error => IrPattern::Wildcard,
                        _ => {
                            self.not_impl("M6", "pattern in generated code", pspan);
                            return None;
                        }
                    }
                }
            }
        })
    }

    fn lower_array_lit(
        &mut self,
        module: usize,
        _node: levy_ast::NodeId,
        elems: &levy_ast::ArrayElems,
        node_ty: &Ty,
        ty: IrType,
        span: Span,
    ) -> Option<IrExprKind> {
        if let Ty::Slice { inner, .. } = node_ty.strip_refined() {
            if let levy_ast::ArrayElems::List(items) = elems {
                let elem_sema = (**inner).clone();
                let elem_ir = self.ir_type(&elem_sema, span)?;
                let arr_ir = self.intern_array(elem_ir, items.len() as u64, span)?;
                let arr_agg = match arr_ir {
                    IrType::Agg(i) => i,
                    _ => return None,
                };
                let mut fields = Vec::new();
                for &it in items {
                    let v = self.lower_expr_as(module, it, &elem_sema)?;
                    let v = self.mark_moved_expr(v);
                    let ispan = self.checked.loaded.modules[module].ast.span(it);
                    fields.push(self.wrap_refined_value(module, v, &elem_sema, "element", ispan)?);
                }
                let base = IrExpr {
                    kind: IrExprKind::ArrayLit { agg: arr_agg, elems: fields },
                    ty: arr_ir,
                    span,
                };
                return Some(IrExprKind::SliceFrom { base: Box::new(base) });
            }
        }
        let elem_sema = match node_ty.strip_refined() {
            Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } => (**elem).clone(),
            Ty::Slice { inner, .. } => (**inner).clone(),
            Ty::Error => return Some(IrExprKind::Error),
            _ => return None,
        };
        let is_dyn = matches!(
            node_ty.strip_refined(),
            Ty::ArraySeq { kind, .. }
                if !matches!(kind, levy_sema::types::SeqKindTy::Bounded(Some(_)))
        );
        let agg = match ty {
            IrType::Agg(i) => i,
            _ => {
                self.not_impl("M7", "array literal of this shape", span);
                return None;
            }
        };
        let stack = self.dest_stack.unwrap_or(self.current_temp_stack);
        match elems {
            levy_ast::ArrayElems::List(items) => {
                let mut vals = Vec::new();
                for &it in items {
                    let v = self.lower_expr_as(module, it, &elem_sema)?;
                    let v = self.mark_moved_expr(v);
                    let ispan = self.checked.loaded.modules[module].ast.span(it);
                    vals.push(self.wrap_refined_value(module, v, &elem_sema, "element", ispan)?);
                }
                if is_dyn {
                    Some(IrExprKind::DynArrayLit { agg, elems: vals, stack })
                } else {
                    Some(IrExprKind::ArrayLit { agg, elems: vals })
                }
            }
            levy_ast::ArrayElems::Repeat(value, count) => {
                let v = self.lower_expr_as(module, *value, &elem_sema)?;
                let vspan = self.checked.loaded.modules[module].ast.span(*value);
                let v = self.wrap_refined_value(module, v, &elem_sema, "element", vspan)?;
                let n = self.const_int(module, *count).unwrap_or(0).max(0) as u64;
                if is_dyn {
                    Some(IrExprKind::DynArrayRepeat { agg, value: Box::new(v), count: n, stack })
                } else {
                    Some(IrExprKind::ArrayRepeat { agg, value: Box::new(v), count: n })
                }
            }
        }
    }

    fn lower_struct_lit(
        &mut self,
        module: usize,
        node: levy_ast::NodeId,
        _qual: &[levy_ast::Name],
        fields: &[levy_ast::NodeId],
        _rest: bool,
        node_ty: &Ty,
        ty: IrType,
        span: Span,
    ) -> Option<IrExprKind> {
        let mut explicit: HashMap<String, levy_ast::NodeId> = HashMap::new();
        for &fid in fields {
            let f = match self.checked.loaded.modules[module].ast.kind(fid).clone() {
                levy_ast::NodeKind::FieldInit(f) => f,
                _ => continue,
            };
            let fname = match &f.name {
                Some(n) => n.text.clone(),
                None => match self.checked.loaded.modules[module].ast.expr(f.value).clone() {
                    levy_ast::ExprKind::Path { qual, .. } if qual.len() == 1 => qual[0].text.clone(),
                    _ => continue,
                },
            };
            explicit.insert(fname, f.value);
        }
        match node_ty.strip_refined() {
            Ty::Struct { def, args: sargs } => {
                let defc = self.checked.def(*def).clone();
                let module_def = defc.module;
                let _info = match defc.kind {
                    DefKind::Struct(s) => s,
                    _ => return None,
                };
                let agg = match ty {
                    IrType::Agg(i) => i,
                    _ => return None,
                };
                let flds = self.checked.struct_fields(*def, sargs);
                let mut vals = Vec::new();
                for f in &flds {
                    let field_ir_ty = self.ir_type(&f.ty, f.span)?;
                    let (source, v, fspan) = if let Some(&vnode) = explicit.get(&f.name) {
                        (module, self.lower_expr_as(module, vnode, &f.ty)?,
                         self.checked.loaded.modules[module].ast.span(vnode))
                    } else if let Some(default) = f.default {
                        (module_def, self.lower_expr_as(module_def, default, &f.ty)?,
                         self.checked.loaded.modules[module_def].ast.span(default))
                    } else {
                        (module, self.zero_expr(field_ir_ty, span), span)
                    };
                    let v = self.mark_moved_expr(v);
                    vals.push(self.wrap_refined_value(source, v, &f.ty, &f.name, fspan)?);
                }
                Some(IrExprKind::AggregateLit { agg, fields: vals })
            }
            Ty::Enum { def, args: eargs, .. } => {
                let variant = match self.checked.resolution(module, node) {
                    Resolution::EnumVariant { variant, .. } => variant,
                    _ => 0,
                };
                let defc = self.checked.def(*def).clone();
                let module_def = defc.module;
                let _info = match defc.kind {
                    DefKind::Enum(e) => e,
                    _ => return None,
                };
                let vi = variant as usize;
                let variants = self.checked.enum_variants(*def, eargs);
                let fs = match variants.get(vi).map(|v| &v.kind) {
                    Some(levy_sema::types::VariantKindInfo::Struct(fs)) => fs.clone(),
                    _ => Vec::new(),
                };
                let agg = match ty {
                    IrType::Agg(i) => i,
                    _ => return None,
                };
                let mut vals = Vec::new();
                for f in &fs {
                    let field_ir_ty = self.ir_type(&f.ty, f.span)?;
                    if let Some(&vnode) = explicit.get(&f.name) {
                        let v = self.lower_expr_as(module, vnode, &f.ty)?;
                        let fspan = self.checked.loaded.modules[module].ast.span(vnode);
                        let v = self.wrap_refined_value(module, v, &f.ty, &f.name, fspan)?;
                        vals.push(v);
                    } else if let Some(default) = f.default {
                        let v = self.lower_expr(module_def, default)?;
                        let fspan = self.checked.loaded.modules[module_def].ast.span(default);
                        let v = self.wrap_refined_value(module_def, v, &f.ty, &f.name, fspan)?;
                        vals.push(v);
                    } else {
                        let v = self.zero_expr(field_ir_ty, span);
                        vals.push(self.wrap_refined_value(module, v, &f.ty, &f.name, span)?);
                    }
                }
                Some(IrExprKind::EnumLit { agg, variant, fields: vals })
            }
            _ => None,
        }
    }

    fn intern_string(&mut self, bytes: Vec<u8>) -> usize {
        if let Some(i) = self.strings.iter().position(|s| s == &bytes) {
            return i;
        }
        self.strings.push(bytes);
        self.strings.len() - 1
    }
}

pub fn sanitize(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "anon".to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use levy_diag::SourceMap;
    use std::path::Path;

    fn lower_source(name: &str, src: &str) -> String {
        let path = std::env::temp_dir().join(format!(
            "levy-ir-{}-{}-{}.levy",
            name,
            std::process::id(),
            std::thread::current().name().unwrap_or("t").replace("::", "_")
        ));
        std::fs::write(&path, src).unwrap();
        let mut sm = SourceMap::new();
        let checked = levy_sema::analyze(Path::new(&path), &mut sm);
        let _ = std::fs::remove_file(&path);
        assert!(
            !checked.has_errors(),
            "unexpected sema diagnostics: {:?}",
            checked.diagnostics
        );
        let (ir, diags) = lower(&checked);
        assert!(diags.is_empty(), "unexpected IR diagnostics: {:?}", diags);
        dump_ir(&ir)
    }

    #[test]
    fn bce_elides_bounds_checks_for_simple_ranges() {
        let dump = lower_source(
            "bce_ok",
            r#"
fn main() {
    let a = [1, 2, 3];
    var total: i32 = 0;
    for i in 0..a.len {
        total += a[i];
    }
    let sl: [:]const i32 = a;
    var total2: i32 = 0;
    for j in 0..sl.len {
        total2 += sl[j];
    }
    let n: i64 = 2;
    var other: i32 = 0;
    for k in 0..n {
        other += a[k];
    }
    let done = other;
}
"#,
        );
        assert_eq!(
            dump.matches("index_nocheck").count(),
            2,
            "simple array/slice loops should elide checks:\n{}",
            dump
        );
        assert_eq!(
            dump.matches("index[").count(),
            1,
            "unknown bound should keep a checked index:\n{}",
            dump
        );
    }

    #[test]
    fn bce_keeps_check_for_non_simple_bound() {
        let dump = lower_source(
            "bce_bad",
            r#"
fn main() {
    let a = [1, 2, 3];
    for i in 0..a.len + 1 {
        let x = a[i];
    }
    let done = 0;
}
"#,
        );
        assert_eq!(
            dump.matches("index_nocheck").count(),
            0,
            "non-simple bound must keep bounds check:\n{}",
            dump
        );
        assert_eq!(dump.matches("index[").count(), 1, "{}", dump);
    }
}
