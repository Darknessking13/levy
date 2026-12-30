//! Typed lowering IR for the M5 executable subset (and a clean landing pad
//! for later milestones). Spans are retained on every node so the C backend
//! can emit `#line` directives.

use levy_ast::{AssignOp, BinOp, UnaryOp};
use levy_diag::{Diagnostic, Span};
use std::collections::{HashMap, HashSet};
use levy_sema::types::{
    BuiltinKind, CheckedProgram, DefKind, FnInfo, IntTy, LocalId, Resolution, Ty,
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
}

#[derive(Clone, Debug)]
pub struct IrAgg {
    pub c_name: String,
    pub size: u64,
    pub align: u64,
    pub kind: IrAggKind,
}

#[derive(Clone, Debug)]
pub enum IrPlace {
    Local(u32, IrType),
    Field { base: Box<IrPlace>, offset: u64, ty: IrType },
    TupleIndex { base: Box<IrPlace>, index: u32, offset: u64, ty: IrType },
}

impl IrPlace {
    pub fn ty(&self) -> IrType {
        match self {
            IrPlace::Local(_, t) => *t,
            IrPlace::Field { ty, .. } => *ty,
            IrPlace::TupleIndex { ty, .. } => *ty,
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
}

#[derive(Clone, Debug)]
pub struct IrParam {
    pub local: u32,
    pub ty: IrType,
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
    pub fn_node: u32,
}

#[derive(Clone, Debug)]
pub struct IrBlock {
    pub stmts: Vec<IrStmt>,
    pub tail: Option<Box<IrExpr>>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum IrStmt {
    Let { local: u32, init: Option<IrExpr>, span: Span },
    Assign { local: u32, op: AssignOp, rhs: IrExpr, span: Span },
    Expr { expr: IrExpr, span: Span },
    Return { expr: Option<IrExpr>, span: Span },
    While { cond: IrExpr, body: IrBlock, span: Span },
    ForRange { local: u32, start: IrExpr, end: IrExpr, inclusive: bool, body: IrBlock, span: Span },
    Loop { body: IrBlock, span: Span },
    AssignPlace { place: IrPlace, op: AssignOp, rhs: IrExpr, span: Span },
    Break { span: Span },
    Continue { span: Span },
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
            | IrStmt::Loop { span, .. }
            | IrStmt::AssignPlace { span, .. }
            | IrStmt::Break { span }
            | IrStmt::Continue { span } => *span,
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
    Unary { op: UnaryOp, expr: Box<IrExpr> },
    Binary { op: BinOp, lhs: Box<IrExpr>, rhs: Box<IrExpr> },
    Cast { expr: Box<IrExpr>, from: IrType, to: IrType, mode: CastMode },
    Call { def_id: u32, args: Vec<IrExpr> },
    Builtin { kind: BuiltinKind, args: Vec<IrExpr> },
    If { cond: Box<IrExpr>, then_block: IrBlock, else_branch: Option<Box<IrExpr>> },
    Block(IrBlock),
    Zero,
    AggregateLit { agg: u32, fields: Vec<IrExpr> },
    EnumLit { agg: u32, variant: u32, fields: Vec<IrExpr> },
    PlaceRead(IrPlace),
    Field { base: Box<IrExpr>, offset: u64 },
    Match { scrut: Box<IrExpr>, arms: Vec<IrArm> },
}

#[derive(Clone, Debug)]
pub struct IrProgram {
    pub functions: Vec<IrFunction>,
    pub strings: Vec<Vec<u8>>,
    pub locals: Vec<IrLocal>,
    pub aggregates: Vec<IrAgg>,
}

impl IrProgram {
    pub fn entry(&self) -> Option<&IrFunction> {
        self.functions.iter().find(|f| f.is_entry)
    }
    pub fn function_by_def(&self, def_id: u32) -> Option<&IrFunction> {
        self.functions.iter().find(|f| f.def_id == def_id)
    }
}

pub fn dump_ir(prog: &IrProgram) -> String {
    let mut out = String::new();
    out.push_str("IrProgram\n");
    for f in &prog.functions {
        out.push_str(&format!(
            "  fn {} [{}]({}) -> {:?}{}\n",
            f.c_name,
            f.name,
            f.params
                .iter()
                .map(|p| format!("l{}:{:?}", p.local, p.ty))
                .collect::<Vec<_>>()
                .join(", "),
            f.ret,
            if f.is_entry { " ; entry" } else { "" }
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
        IrExprKind::Unary { op, expr } => format!("({:?} {})", op, dump_expr_inline(expr)),
        IrExprKind::Binary { op, lhs, rhs } => format!(
            "({} {} {})",
            dump_expr_inline(lhs),
            op.symbol(),
            dump_expr_inline(rhs)
        ),
        IrExprKind::Cast { expr, to, mode, .. } => format!(
            "(cast{:?} {} -> {:?})",
            mode,
            dump_expr_inline(expr),
            to
        ),
        IrExprKind::Call { def_id, args } => format!(
            "call#{}[{}]",
            def_id,
            args.iter().map(dump_expr_inline).collect::<Vec<_>>().join(", ")
        ),
        IrExprKind::Builtin { kind, args } => format!(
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
    }
}

struct Lower<'a> {
    checked: &'a CheckedProgram,
    diags: Vec<Diagnostic>,
    strings: Vec<Vec<u8>>,
    locals: Vec<IrLocal>,
    aggregates: Vec<IrAgg>,
    agg_keys: HashMap<AggKey, u32>,
    building: HashSet<AggKey>,
    failed: bool,
    current_fn_node: u32,
    added_locals: HashSet<u32>,
    next_synthetic_local: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum AggKey {
    Struct(u32),
    Tuple(Vec<IrType>),
    Enum(u32, bool),
}

pub fn lower(checked: &CheckedProgram) -> (IrProgram, Vec<Diagnostic>) {
    let mut l = Lower {
        checked,
        diags: Vec::new(),
        strings: Vec::new(),
        locals: Vec::new(),
        aggregates: Vec::new(),
        agg_keys: HashMap::new(),
        building: HashSet::new(),
        failed: false,
        current_fn_node: u32::MAX,
        added_locals: HashSet::new(),
        next_synthetic_local: checked.locals.len() as u32,
    };
    l.check_value_cycles();
    if !l.diags.is_empty() {
        return (
            IrProgram {
                functions: Vec::new(),
                strings: Vec::new(),
                locals: Vec::new(),
                aggregates: Vec::new(),
            },
            l.diags,
        );
    }
    let mut functions = Vec::new();
    let defs = checked.defs.len();
    for i in 0..defs {
        let def = checked.def(levy_sema::types::DefId(i as u32)).clone();
        let DefKind::Fn(fn_info) = def.kind else { continue };
        if fn_info.body.is_none() {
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
            Ty::Struct(id) | Ty::Enum { def: id, .. } => out.push(*id),
            Ty::Tuple(elems) => {
                for e in elems {
                    self.type_edges(e, out);
                }
            }
            Ty::Array { elem, .. } => self.type_edges(elem, out),
            Ty::ArraySeq { elem, kind: levy_sema::types::SeqKindTy::Bounded(_) } => {
                self.type_edges(elem, out)
            }
            Ty::Optional(inner) => self.type_edges(inner, out),
            Ty::ErrorUnion(ok, err) => {
                self.type_edges(ok, out);
                self.type_edges(err, out);
            }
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

    fn layout_fields(&self, tys: &[(String, IrType)], is_extern: bool) -> (Vec<IrField>, u64, u64) {
        let mut fields = Vec::new();
        let mut offset = 0u64;
        let mut max_align = 1u64;
        for (name, ty) in tys {
            let (size, align) = self.ir_size_align(*ty);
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
            Ty::Struct(_) | Ty::Enum { .. } | Ty::Tuple(_) => "M6",
            Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. } => "M7",
            Ty::Optional(_) | Ty::ErrorUnion(..) => "M9",
            Ty::Ref { .. } => "M8",
            _ => "M6",
        };
        self.not_impl(ms, &format!("values of type `{}` in generated code", name), span);
    }

    fn ir_type(&mut self, ty: &Ty, span: Span) -> Option<IrType> {
        if let Some(t) = map_ty(ty) {
            return Some(t);
        }
        match ty.strip_refined() {
            Ty::Struct(def) => self.intern_struct(*def, span),
            Ty::Enum { def, var_mode } => self.intern_enum(*def, *var_mode, span),
            Ty::Tuple(elems) => {
                let mut tys = Vec::new();
                for e in elems {
                    tys.push(self.ir_type(e, span)?);
                }
                self.intern_tuple(tys, span)
            }
            Ty::Error => None,
            other => {
                self.unsupported_type(other, span);
                None
            }
        }
    }

    fn intern_struct(&mut self, def_id: levy_sema::types::DefId, span: Span) -> Option<IrType> {
        let key = AggKey::Struct(def_id.0);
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
        for f in &info.fields {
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
        span: Span,
    ) -> Option<IrType> {
        if var_mode {
            self.not_impl("M7", "variable-mode enums (`Enum..`) in generated code", span);
            return None;
        }
        let key = AggKey::Enum(def_id.0, var_mode);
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
        for v in &info.variants {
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

    fn agg_fields(&self, t: IrType) -> Option<&[IrField]> {
        match t {
            IrType::Agg(i) => match &self.aggregates.get(i as usize)?.kind {
                IrAggKind::Struct { fields, .. } => Some(fields),
                IrAggKind::Tuple { fields } => Some(fields),
                IrAggKind::Enum { .. } => None,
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
        let span = info.span;
        let ret = match self.ir_type(&info.ret, info.signature_span) {
            Some(t) => t,
            None => return None,
        };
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
        let body = info.body.map(|b| self.lower_block(module, b));
        if self.failed {
            return None;
        }
        let is_entry = module == self.checked.loaded.entry && info.name == "main";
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
            fn_node: fn_node.0,
        })
    }

    fn lower_block(&mut self, module: usize, block: levy_ast::NodeId) -> IrBlock {
        let b = self.checked.loaded.modules[module]
            .ast
            .block(block)
            .cloned()
            .unwrap_or(levy_ast::Block { stmts: Vec::new(), tail: None, span: Span::dummy() });
        let mut stmts = Vec::new();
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
                    | levy_ast::ExprKind::Bail { .. } => {
                        self.lower_stmt_expr(module, tid, &mut stmts);
                    }
                    _ => {
                        tail = self.lower_expr(module, tid).map(Box::new);
                    }
                }
            }
        }
        IrBlock { stmts, tail, span: b.span }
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
        self.locals.push(IrLocal {
            id,
            name: name.to_string(),
            ty,
            span,
            is_param,
            fn_node,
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

    fn new_synthetic_expr_local(&mut self, ty: IrType, name: &str, span: Span, span_expr: Span) -> IrExpr {
        let id = self.new_synthetic_local(ty, name, span);
        IrExpr { kind: IrExprKind::Local(id), ty, span: span_expr }
    }

    fn find_local_by_span(&self, module: usize, name: &str, span: Span) -> Option<LocalId> {
        self.checked
            .locals
            .iter()
            .enumerate()
            .find(|(_, l)| l.module == module && l.name == name && l.decl_span == span)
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
            levy_ast::StmtKind::Let { kind, pat, init, .. } => {
                let resolution = self.checked.resolution(module, pat);
                if let Resolution::Local(local) = resolution {
                    let lty = self.checked.local(local).ty.clone();
                    let Some(ity) = self.ir_type(&lty, span) else { return };
                    let lname = self.checked.local(local).name.clone();
                    let ldecl = self.checked.local(local).decl_span;
                    let lfn = self.checked.local(local).fn_node.map(|n| n.0).unwrap_or(self.current_fn_node);
                    self.ensure_local_with_ty(local.0, ity, &lname, ldecl, false, lfn);
                    let init_ir = match init {
                        Some(e) => match self.lower_expr(module, e) {
                            Some(x) => Some(x),
                            None => return,
                        },
                        None => None,
                    };
                    let _ = (kind, ity);
                    out.push(IrStmt::Let { local: local.0, init: init_ir, span });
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
                let init_ir = match self.lower_expr(module, init_node) {
                    Some(x) => x,
                    None => return,
                };
                let init_ty = self.checked.node_ty(module, init_node).clone();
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
                        let Some(r) = self.lower_expr(module, rhs) else { return };
                        out.push(IrStmt::Assign { local: local.0, op, rhs: r, span });
                        return;
                    }
                }
                let Some(place) = self.lower_place(module, lhs) else { return };
                let Some(r) = self.lower_expr(module, rhs) else { return };
                out.push(IrStmt::AssignPlace { place, op, rhs: r, span });
            }
            levy_ast::StmtKind::Expr { expr, .. } => {
                self.lower_stmt_expr(module, expr, out);
            }
            levy_ast::StmtKind::Defer { span, .. } => {
                self.not_impl("M9", "`defer` statements", span);
            }
            levy_ast::StmtKind::Guard { span, .. } => {
                self.not_impl("M9", "`guard` statements", span);
            }
            levy_ast::StmtKind::Assert { span, .. } => {
                self.not_impl("M11", "`assert` statements", span);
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
                    if let (levy_ast::PatternSub::Struct { fields, .. }, Ty::Struct(def)) = (&sub, ty.strip_refined()) {
                        let defc = self.checked.def(*def).clone();
                        if let DefKind::Struct(info) = defc.kind {
                            let base_ir_ty = base.ty;
                            let Some(agg_ty) = self.ir_type(ty, pspan) else { return };
                            let fields_ir: Vec<IrField> = self.agg_fields(agg_ty).map(|f| f.to_vec()).unwrap_or_default();
                            let _ = base_ir_ty;
                            for &fpnode in fields {
                                let fpv = match self.checked.loaded.modules[module].ast.kind(fpnode).clone() {
                                    levy_ast::NodeKind::FieldPat(f) => f,
                                    _ => continue,
                                };
                                let Some(finfo) = info.fields.iter().find(|f| f.name == fpv.name.text) else { continue };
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
                let x = match e {
                    Some(v) => match self.lower_expr(module, v) {
                        Some(x) => Some(x),
                        None => return,
                    },
                    None => None,
                };
                out.push(IrStmt::Return { expr: x, span });
            }
            levy_ast::ExprKind::Break(e) => {
                let _ = e;
                out.push(IrStmt::Break { span });
            }
            levy_ast::ExprKind::Continue => out.push(IrStmt::Continue { span }),
            levy_ast::ExprKind::While { cond, body, .. } => {
                let c = match self.lower_expr(module, cond) {
                    Some(c) => c,
                    None => return,
                };
                let b = self.lower_block(module, body);
                out.push(IrStmt::While { cond: c, body: b, span });
            }
            levy_ast::ExprKind::Loop { body } => {
                let b = self.lower_block(module, body);
                out.push(IrStmt::Loop { body: b, span });
            }
            levy_ast::ExprKind::For { binding, iter, range_end, body, .. } => {
                if let Some((end, inclusive)) = range_end {
                    let local_id = self.find_local_by_span(module, &binding.first.text, binding.first.span);
                    let Some(lid) = local_id else {
                        self.not_impl("M5", "for-range loop binding", span);
                        return;
                    };
                    self.ensure_local(lid.0, span);
                    let start = match self.lower_expr(module, iter) {
                        Some(x) => x,
                        None => return,
                    };
                    let end_ir = match self.lower_expr(module, end) {
                        Some(x) => x,
                        None => return,
                    };
                    let b = self.lower_block(module, body);
                    out.push(IrStmt::ForRange {
                        local: lid.0,
                        start,
                        end: end_ir,
                        inclusive,
                        body: b,
                        span,
                    });
                } else {
                    self.not_impl("M7", "iteration over arrays/slices in `for`", span);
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

    fn lower_place(&mut self, module: usize, node: levy_ast::NodeId) -> Option<IrPlace> {
        let ast = &self.checked.loaded.modules[module].ast;
        let ek = ast.expr(node).clone();
        let span = ast.span(node);
        match ek {
            levy_ast::ExprKind::Path { .. } => {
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
            levy_ast::ExprKind::Field { base, name } => {
                let bp = self.lower_place(module, base)?;
                let bty = self.checked.node_ty(module, base).clone();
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
                let bp = self.lower_place(module, base)?;
                let bty = self.checked.node_ty(module, base).clone();
                let agg_ty = self.ir_type(&bty, span)?;
                let Some((offset, fity)) = self.tuple_field_offset(agg_ty, index) else {
                    self.not_impl("M6", "tuple indexing in generated code", span);
                    return None;
                };
                Some(IrPlace::TupleIndex { base: Box::new(bp), index, offset, ty: fity })
            }
            _ => {
                self.not_impl("M6", "assignment to this place", span);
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
                self.not_impl("M9", "`null` values in generated code", span);
                return None;
            }
            levy_ast::ExprKind::SelfExpr => {
                self.not_impl("M6", "`self` expressions", span);
                return None;
            }
            levy_ast::ExprKind::Path { .. } => match self.checked.resolution(module, node) {
                Resolution::Local(l) => {
                    self.ensure_local(l.0, span);
                    IrExprKind::Local(l.0)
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
                Resolution::Def(_) => {
                    self.not_impl("M5", "global/constant values in generated code", span);
                    return None;
                }
                _ => {
                    self.not_impl("M10", "function values in generated code", span);
                    return None;
                }
            },
            levy_ast::ExprKind::Unary { op, expr } => {
                let e = self.lower_expr(module, expr)?;
                IrExprKind::Unary { op, expr: Box::new(e) }
            }
            levy_ast::ExprKind::Binary { op, lhs, rhs, .. } => {
                if op == levy_ast::BinOp::Coalesce {
                    self.not_impl("M9", "`??` coalescing", span);
                    return None;
                }
                let l = self.lower_expr(module, lhs)?;
                let r = self.lower_expr(module, rhs)?;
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
                    Resolution::EnumVariant { .. } => {
                        let agg = match ty {
                            IrType::Agg(i) => i,
                            _ => {
                                self.not_impl("M6", "enum variant constructor", span);
                                return None;
                            }
                        };
                        let variant = match res {
                            Resolution::EnumVariant { variant, .. } => variant,
                            _ => 0,
                        };
                        let mut iargs = Vec::new();
                        for a in args {
                            iargs.push(self.lower_expr(module, a)?);
                        }
                        IrExprKind::EnumLit { agg, variant, fields: iargs }
                    }
                    Resolution::Def(def) => {
                        let d = self.checked.def(def);
                        match d.kind.clone() {
                            DefKind::Fn(_) => {
                                let mut iargs = Vec::new();
                                for a in args {
                                    iargs.push(self.lower_expr(module, a)?);
                                }
                                IrExprKind::Call { def_id: def.0, args: iargs }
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
                        | BuiltinKind::Eprintln
                        | BuiltinKind::Str
                        | BuiltinKind::Abort
                        | BuiltinKind::Exit => {
                            let mut iargs = Vec::new();
                            for a in args {
                                iargs.push(self.lower_expr(module, a)?);
                            }
                            IrExprKind::Builtin { kind: b, args: iargs }
                        }
                        BuiltinKind::Some | BuiltinKind::Ok | BuiltinKind::Err => {
                            self.not_impl("M9", "optional/error-union constructors in generated code", span);
                            return None;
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
                    let b = self.lower_expr(module, base)?;
                    let bty = self.checked.node_ty(module, base).clone();
                    let agg_ty = self.ir_type(&bty, span)?;
                    let Some(offset) = self.field_offset(agg_ty, &name.text, span) else {
                        self.not_impl("M6", "field access in generated code", span);
                        return None;
                    };
                    IrExprKind::Field { base: Box::new(b), offset }
                }
            }
            levy_ast::ExprKind::TupleIndex { base, index } => {
                let b = self.lower_expr(module, base)?;
                let bty = self.checked.node_ty(module, base).clone();
                let agg_ty = self.ir_type(&bty, span)?;
                let Some((offset, _)) = self.tuple_field_offset(agg_ty, index) else {
                    self.not_impl("M6", "tuple indexing in generated code", span);
                    return None;
                };
                IrExprKind::Field { base: Box::new(b), offset }
            }
            levy_ast::ExprKind::Index { .. } => {
                self.not_impl("M7", "array/slice indexing in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Slice { .. } => {
                self.not_impl("M7", "slicing in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Try(_) => {
                self.not_impl("M9", "`?` propagation in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Bang(_) => {
                self.not_impl("M9", "`!` force unwrap in generated code", span);
                return None;
            }
            levy_ast::ExprKind::TypeApply { .. } => {
                self.not_impl("M10", "generic value application in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Closure { .. } => {
                self.not_impl("M10", "closures in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Quant { .. } => {
                self.not_impl("M11", "quantifiers in generated code", span);
                return None;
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
            levy_ast::ExprKind::Return(_) => {
                self.not_impl("M5", "`return` inside an expression position", span);
                return None;
            }
            levy_ast::ExprKind::Bail { .. } => {
                self.not_impl("M9", "`bail ... to`", span);
                return None;
            }
            levy_ast::ExprKind::Break(_) | levy_ast::ExprKind::Continue => {
                self.not_impl("M5", "jump inside expression position", span);
                return None;
            }
            levy_ast::ExprKind::StructLit { qual, args, fields, rest } => {
                if !args.is_empty() {
                    self.not_impl("M10", "generic struct literals", span);
                    return None;
                }
                self.lower_struct_lit(module, node, &qual, &fields, rest, &node_ty, ty, span)?
            }
            levy_ast::ExprKind::Tuple(elems) => {
                if ty == IrType::Unit {
                    IrExprKind::Zero
                } else {
                    let mut fs = Vec::new();
                    for e in elems {
                        fs.push(self.lower_expr(module, e)?);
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
            levy_ast::ExprKind::ArrayLit(_) => {
                self.not_impl("M7", "array literals in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Builtin(b) => {
                match b {
                    levy_ast::Builtin::Default { .. } => IrExprKind::Zero,
                    levy_ast::Builtin::Copy(_) => {
                        self.not_impl("M8", "`copy(...)`", span);
                        return None;
                    }
                    levy_ast::Builtin::Sizeof(_) => {
                        self.not_impl("M7", "`sizeof(...)`", span);
                        return None;
                    }
                    levy_ast::Builtin::Spawn { .. } => {
                        self.not_impl("M14", "`spawn`", span);
                        return None;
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
                kind: IrExprKind::Block(IrBlock { stmts: Vec::new(), tail: None, span }),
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
        ty: IrType,
        span: Span,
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
            levy_ast::PatternKind::Null => {
                self.not_impl("M9", "`null` patterns in generated code", pspan);
                return None;
            }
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
                        Ty::Optional(_) | Ty::ErrorUnion(..) => {
                            self.not_impl("M9", "optional/error-union patterns in generated code", pspan);
                            return None;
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

    fn lower_struct_lit(
        &mut self,
        module: usize,
        node: levy_ast::NodeId,
        _qual: &[levy_ast::Name],
        fields: &[levy_ast::NodeId],
        rest: bool,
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
            Ty::Struct(def) => {
                let defc = self.checked.def(*def).clone();
                let module_def = defc.module;
                let info = match defc.kind {
                    DefKind::Struct(s) => s,
                    _ => return None,
                };
                let agg = match ty {
                    IrType::Agg(i) => i,
                    _ => return None,
                };
                let mut vals = Vec::new();
                for f in &info.fields {
                    let field_ir_ty = self.ir_type(&f.ty, f.span)?;
                    if let Some(&vnode) = explicit.get(&f.name) {
                        vals.push(self.lower_expr(module, vnode)?);
                    } else if let Some(default) = f.default {
                        vals.push(self.lower_expr(module_def, default)?);
                    } else if rest {
                        vals.push(self.zero_expr(field_ir_ty, span));
                    } else {
                        vals.push(self.zero_expr(field_ir_ty, span));
                    }
                }
                Some(IrExprKind::AggregateLit { agg, fields: vals })
            }
            Ty::Enum { def, .. } => {
                let variant = match self.checked.resolution(module, node) {
                    Resolution::EnumVariant { variant, .. } => variant,
                    _ => 0,
                };
                let defc = self.checked.def(*def).clone();
                let module_def = defc.module;
                let info = match defc.kind {
                    DefKind::Enum(e) => e,
                    _ => return None,
                };
                let vi = variant as usize;
                let fs = match info.variants.get(vi).map(|v| &v.kind) {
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
                        vals.push(self.lower_expr(module, vnode)?);
                    } else if let Some(default) = f.default {
                        vals.push(self.lower_expr(module_def, default)?);
                    } else {
                        vals.push(self.zero_expr(field_ir_ty, span));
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
