//! Typed lowering IR for the M5 executable subset (and a clean landing pad
//! for later milestones). Spans are retained on every node so the C backend
//! can emit `#line` directives.

use levy_ast::{AssignOp, BinOp, UnaryOp};
use levy_diag::{Diagnostic, Span};
use levy_sema::types::{
    BuiltinKind, CheckedProgram, DefKind, FnInfo, IntTy, LocalId, Resolution, Ty,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
pub struct IrLocal {
    pub id: u32,
    pub name: String,
    pub ty: IrType,
    pub span: Span,
    pub is_param: bool,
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
}

#[derive(Clone, Debug)]
pub struct IrProgram {
    pub functions: Vec<IrFunction>,
    pub strings: Vec<Vec<u8>>,
    pub locals: Vec<IrLocal>,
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
    }
}

struct Lower<'a> {
    checked: &'a CheckedProgram,
    diags: Vec<Diagnostic>,
    strings: Vec<Vec<u8>>,
    locals: Vec<IrLocal>,
    failed: bool,
}

pub fn lower(checked: &CheckedProgram) -> (IrProgram, Vec<Diagnostic>) {
    let mut l = Lower {
        checked,
        diags: Vec::new(),
        strings: Vec::new(),
        locals: Vec::new(),
        failed: false,
    };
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
    }
    (
        IrProgram { functions, strings: l.strings, locals: l.locals },
        l.diags,
    )
}

impl<'a> Lower<'a> {
    fn not_impl(&mut self, milestone: &str, what: &str, span: Span) {
        if self.failed {
            return;
        }
        self.failed = true;
        self.diags.push(Diagnostic::error(
            "E1009",
            format!("not yet implemented (milestone {}): {}", milestone, what),
            span,
        ));
    }

    fn unsupported_type(&mut self, ty: &Ty, span: Span) {
        let name = self.checked.ty_string(ty);
        let ms = match ty.strip_refined() {
            Ty::Struct(_) | Ty::Enum { .. } | Ty::Tuple(_) => "M6",
            Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. } => "M7",
            Ty::Optional(_) | Ty::ErrorUnion(..) => "M9",
            _ => "M6",
        };
        self.not_impl(ms, &format!("values of type `{}` in generated code", name), span);
    }

    fn ir_type(&mut self, ty: &Ty, span: Span) -> Option<IrType> {
        if let Some(t) = map_ty(ty) {
            Some(t)
        } else {
            self.unsupported_type(ty, span);
            None
        }
    }

    fn lower_fn(
        &mut self,
        def_id: u32,
        module: usize,
        fn_node: levy_ast::NodeId,
        info: &FnInfo,
    ) -> Option<IrFunction> {
        self.failed = false;
        let span = info.span;
        let ret = match map_ty(&info.ret) {
            Some(t) => t,
            None => {
                self.unsupported_type(&info.ret, info.signature_span);
                return None;
            }
        };
        let mut params = Vec::new();
        for p in &info.params {
            let Some(t) = map_ty(&p.ty) else {
                self.unsupported_type(&p.ty, p.span);
                return None;
            };
            params.push(IrParam { local: p.local.0, ty: t });
        }
        // Collect all locals attached to this function.
        for (idx, loc) in self.checked.locals.iter().enumerate() {
            if loc.fn_node == Some(fn_node) {
                if let Some(t) = map_ty(&loc.ty) {
                    let lid = idx as u32;
                    if !self.locals.iter().any(|x| x.id == lid) {
                        let is_param = info.params.iter().any(|p| p.local.0 == lid);
                        self.locals.push(IrLocal {
                            id: lid,
                            name: loc.name.clone(),
                            ty: t,
                            span: loc.decl_span,
                            is_param,
                        });
                    }
                }
            }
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
                let local = match resolution {
                    Resolution::Local(l) => l,
                    _ => {
                        self.not_impl("M6", "destructuring `let` patterns in generated code", span);
                        return;
                    }
                };
                let lty = self.checked.local(local).ty.clone();
                if map_ty(&lty).is_none() {
                    self.unsupported_type(&lty, span);
                    return;
                }
                let init_ir = match init {
                    Some(e) => match self.lower_expr(module, e) {
                        Some(x) => Some(x),
                        None => return,
                    },
                    None => {
                        // `var x: T;` default-zero initializes.
                        None
                    }
                };
                let _ = kind;
                out.push(IrStmt::Let { local: local.0, init: init_ir, span });
            }
            levy_ast::StmtKind::Assign { lhs, op, rhs, span, .. } => {
                let local = match self.checked.resolution(module, lhs) {
                    Resolution::Local(l) => l,
                    _ => {
                        self.not_impl("M6", "assignment to non-local places", span);
                        return;
                    }
                };
                let Some(r) = self.lower_expr(module, rhs) else { return };
                out.push(IrStmt::Assign { local: local.0, op, rhs: r, span });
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
                if let Some(t) = b.tail {
                    out.push(IrStmt::Expr { expr: *t, span });
                }
                out.extend(b.stmts);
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

    fn find_local_by_span(&self, module: usize, name: &str, span: Span) -> Option<LocalId> {
        self.checked
            .locals
            .iter()
            .enumerate()
            .find(|(_, l)| l.module == module && l.name == name && l.decl_span == span)
            .map(|(i, _)| LocalId(i as u32))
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
            levy_ast::ExprKind::Path { .. } => {
                match self.checked.resolution(module, node) {
                    Resolution::Local(l) => IrExprKind::Local(l.0),
                    Resolution::Def(_) => {
                        self.not_impl("M5", "global/constant values in generated code", span);
                        return None;
                    }
                    _ => {
                        self.not_impl("M10", "function values in generated code", span);
                        return None;
                    }
                }
            }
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
                let Some(to) = map_ty(&tgt_ty) else {
                    self.unsupported_type(&tgt_ty, span);
                    return None;
                };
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
                                if let Some(to) = map_ty(&target) {
                                    if let Some(arg) = args.first() {
                                        let e = self.lower_expr(module, *arg)?;
                                        let from = e.ty;
                                        let mode = if qual[0].text == "to" { CastMode::AlwaysChecked } else { CastMode::AlwaysWrap };
                                        return Some(IrExpr { kind: IrExprKind::Cast { expr: Box::new(e), from, to, mode }, ty: to, span });
                                    }
                                } else {
                                    self.unsupported_type(&target, span);
                                    return None;
                                }
                            }
                        }
                    }
                }
                match res {
                    Resolution::Def(def) => {
                        let d = self.checked.def(def);
                        let DefKind::Fn(f) = d.kind.clone() else {
                            self.not_impl("M6", "struct/enum constructors in generated code", span);
                            return None;
                        };
                        let _ = f;
                        let mut iargs = Vec::new();
                        for a in args {
                            iargs.push(self.lower_expr(module, a)?);
                        }
                        IrExprKind::Call { def_id: def.0, args: iargs }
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
            levy_ast::ExprKind::Field { .. } => {
                self.not_impl("M6", "field access in generated code", span);
                return None;
            }
            levy_ast::ExprKind::TupleIndex { .. } => {
                self.not_impl("M6", "tuple indexing in generated code", span);
                return None;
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
            levy_ast::ExprKind::If { cond, then_block, else_branch, .. } => {
                let c = self.lower_expr(module, cond)?;
                let tb = self.lower_block(module, then_block);
                let eb = match else_branch {
                    Some(e) => {
                        let ast_e = self.checked.loaded.modules[module].ast.kind(e);
                        if matches!(ast_e, levy_ast::NodeKind::Block(_)) {
                            let b = self.lower_block(module, e);
                            Some(Box::new(IrExpr {
                                span: self.checked.loaded.modules[module].ast.span(e),
                                ty: IrType::Unit,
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
            levy_ast::ExprKind::Match { .. } => {
                self.not_impl("M6", "`match` expressions in generated code", span);
                return None;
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
            levy_ast::ExprKind::StructLit { .. } => {
                self.not_impl("M6", "struct literals in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Tuple(_) => {
                self.not_impl("M6", "tuple values in generated code", span);
                return None;
            }
            levy_ast::ExprKind::ArrayLit(_) => {
                self.not_impl("M7", "array literals in generated code", span);
                return None;
            }
            levy_ast::ExprKind::Builtin(b) => {
                let ms = match b {
                    levy_ast::Builtin::Copy(_) => ("M8", "`copy(...)`"),
                    levy_ast::Builtin::Default { .. } => ("M6", "`default.[T]()`"),
                    levy_ast::Builtin::Sizeof(_) => ("M7", "`sizeof(...)`"),
                    levy_ast::Builtin::Spawn { .. } => ("M14", "`spawn`"),
                };
                self.not_impl(ms.0, ms.1, span);
                return None;
            }
        };
        Some(IrExpr { kind, ty, span })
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
