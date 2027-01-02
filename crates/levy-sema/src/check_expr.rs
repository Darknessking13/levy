impl Sema {
// Included inside `impl Sema` from check.rs.

fn is_endpoint_ty(ty: &Ty) -> bool {
    matches!(ty.strip_refined(), Ty::Sender(_) | Ty::Receiver(_))
}

fn mark_moved_node(&mut self, ctx: &mut FnCtx, node: NodeId) {
    let module = ctx.module;
    let res = self.module_infos[module]
        .resolutions
        .get(node.0 as usize)
        .cloned()
        .unwrap_or(Resolution::None);
    if let Resolution::Local(lid) = res {
        let ty = self.local_info(lid).ty.clone();
        if Self::is_endpoint_ty(&ty) {
            ctx.moved.insert(lid);
        }
    }
}

fn check_block(&mut self, ctx: &mut FnCtx, block: NodeId, expected: Option<Ty>) -> Ty {
    let b = match self.loaded.modules[ctx.module].ast.block(block).cloned() {
        Some(b) => b,
        None => return Ty::Error,
    };
    ctx.scopes.push(HashMap::new());
    for stmt in b.stmts {
        self.check_stmt(ctx, stmt);
    }
    let ty = if let Some(tail) = b.tail {
        let t = self.check_expr(ctx, tail, expected.clone());
        let t = self.finalize_pub(ctx.module, tail, &t);
        if let Some(exp) = &expected {
            if !self.coerce_pub(ctx, tail, &t, exp) {
                let sp = self.span_of(ctx.module, tail);
                self.mismatch(sp, exp, &t);
                Ty::Error
            } else {
                t
            }
        } else {
            t
        }
    } else {
        Ty::Unit
    };
    ctx.scopes.pop();
    ty
}

fn check_stmt(&mut self, ctx: &mut FnCtx, stmt: NodeId) {
    let kind = match self.loaded.modules[ctx.module].ast.kind(stmt).clone() {
        NodeKind::Stmt(s) => s,
        _ => return,
    };
    match kind {
        StmtKind::Let { kind: bkind, pat, ty, init, span } => {
            let annotated = ty.map(|t| {
                let saved = self.enter_fragment_scope(ctx);
                let ty = self.resolve_type_pub(ctx.module, t);
                self.fragment_locals = saved;
                ty
            });
            let init_ty = init.map(|i| {
                let t = self.check_expr(ctx, i, annotated.clone());
                let t = self.finalize_pub(ctx.module, i, &t);
                if let Some(ann) = &annotated {
                    if !self.coerce_pub(ctx, i, &t, ann) {
                        let sp = self.span_of(ctx.module, i);
                        self.mismatch(sp, ann, &t);
                    }
                }
                t
            });
            let bind_ty = match (&annotated, &init_ty) {
                (Some(a), _) => a.clone(),
                (None, Some(t)) => t.clone(),
                (None, None) => {
                    self.err_pub(
                        "E1004",
                        format!("cannot infer the type of `{}` binding without a type annotation or initializer", match bkind {
                            BindingKind::Let => "let",
                            BindingKind::Var => "var",
                            BindingKind::Const => "const",
                        }),
                        span,
                    );
                    Ty::Error
                }
            };
            if let (Some(init_node), Some(it)) = (init, &init_ty) {
                let vname = self
                    .pattern_let_name(ctx.module, pat)
                    .unwrap_or_else(|| "binding".to_string());
                self.reject_escaping_callable(
                    ctx.module,
                    init_node,
                    it,
                    &format!("variable `{}`", vname),
                );
            }
            if let Some(init_node) = init {
                self.check_copy_into(ctx.module, init_node, &bind_ty, self.pattern_let_name(ctx.module, pat));
                if Self::is_endpoint_ty(&bind_ty) {
                    self.mark_moved_node(ctx, init_node);
                }
            }
            let mutable = bkind == BindingKind::Var;
            let is_const = bkind == BindingKind::Const;
            let mut binds = Vec::new();
            self.collect_let_pattern(ctx, pat, &bind_ty, mutable, is_const, &mut binds, span);
            let atom = if is_const && binds.len() == 1 {
                let saved = self.enter_fragment_scope(ctx);
                let atom = init.and_then(|i| self.frag_analyze_const(ctx.module, i, Some(&bind_ty)).ok()?.atom);
                self.fragment_locals = saved;
                atom
            } else { None };
            for b in binds {
                let id = self.insert_local(ctx, &b.name, b.ty, mutable, is_const, b.span, b.node);
                if let Some(v) = &atom { self.local_constants.insert(id, v.clone()); }
            }
            if init.is_none() && annotated.is_some() && mutable {
                // `var x: T;` is allowed if T has a default (M6 type defaults).
            }
        }
        StmtKind::Defer { body, span: _ } => {
            ctx.defer_depth += 1;
            let b = self.loaded.modules[ctx.module].ast.kind(body).clone();
            match b {
                NodeKind::Block(_) => {
                    let _ = self.check_block(ctx, body, Some(Ty::Unit));
                }
                NodeKind::Stmt(_) => self.check_stmt(ctx, body),
                _ => {
                    let _ = self.check_expr(ctx, body, None);
                }
            }
            ctx.defer_depth -= 1;
        }
        StmtKind::Guard { kind, span: _ } => {
            match kind {
                GuardKind::Let { pat, expr, else_block } => {
                    let et = self.check_expr(ctx, expr, None);
                    let et = self.finalize_pub(ctx.module, expr, &et);
                    let mut cov = Coverage::default();
                    let mut binds = Vec::new();
                    self.check_match_pattern(ctx, pat, &et, &mut binds, &mut cov);
                    let _ = self.check_block(ctx, else_block, Some(Ty::Unit));
                    for b in binds {
                        self.insert_local(ctx, &b.name, b.ty, false, false, b.span, b.node);
                    }
                }
                GuardKind::Expr { cond, else_block, .. } => {
                    let t = self.check_expr(ctx, cond, Some(Ty::Bool));
                    let t = self.finalize_pub(ctx.module, cond, &t);
                    self.require_bool(ctx, cond, &t, "`guard` condition");
                    if let Some(e) = else_block {
                        self.check_block(ctx, e, Some(Ty::Unit));
                    }
                }
            }
        }
        StmtKind::Assert { cond, span } => {
            if ctx.spec_body {
                self.err_pub(
                    "E0804",
                    "`spec fn` body is outside the decidable fragment",
                    span,
                );
            }
            let saved_in_assert = ctx.in_assert;
            ctx.in_assert = true;
            let t = self.check_expr(ctx, cond, Some(Ty::Bool));
            let t = self.finalize_pub(ctx.module, cond, &t);
            self.require_bool(ctx, cond, &t, "`assert` condition");
            ctx.in_assert = saved_in_assert;
        }
        StmtKind::Assign { lhs, op, rhs, op_span, span } => {
            let lhs_ty = self.check_expr(ctx, lhs, None);
            let lhs_ty = self.finalize_pub(ctx.module, lhs, &lhs_ty);
            self.check_mutation_purity(ctx, lhs, span, None);
            if op == AssignOp::Eq {
                self.check_assignable(ctx, lhs, span);
                let rt = self.check_expr(ctx, rhs, Some(lhs_ty.clone()));
                let rt = self.finalize_pub(ctx.module, rhs, &rt);
                self.reject_escaping_callable(ctx.module, rhs, &rt, "assignment");
                self.check_implicit_copy(ctx.module, rhs, &lhs_ty);
                if !self.coerce_pub(ctx, rhs, &rt, &lhs_ty) {
                    let sp = self.span_of(ctx.module, rhs);
                    self.mismatch(sp, &lhs_ty, &rt);
                }
                if Self::is_endpoint_ty(&lhs_ty) {
                    self.mark_moved_node(ctx, rhs);
                }
            } else {
                self.check_assignable(ctx, lhs, span);
                let rt = self.check_expr(ctx, rhs, Some(lhs_ty.clone()));
                let rt = self.finalize_pub(ctx.module, rhs, &rt);
                self.reject_escaping_callable(ctx.module, rhs, &rt, "assignment");
                if !lhs_ty.is_int() && !matches!(lhs_ty, Ty::Float(_)) {
                    self.err_pub(
                        "E0303",
                        format!(
                            "compound assignment requires a numeric left-hand side, found `{}`",
                            self.ty_str(&lhs_ty)
                        ),
                        op_span,
                    );
                } else if !self.coerce_pub(ctx, rhs, &rt, &lhs_ty) {
                    self.bin_type_error(span, &lhs_ty, &rt, op);
                }
            }
        }
        StmtKind::Expr { expr, .. } => {
            let t = self.check_expr(ctx, expr, None);
            self.reject_escaping_callable(ctx.module, expr, &t, "an expression statement");
        }
    }
}

fn check_assignable(&mut self, ctx: &mut FnCtx, lhs: NodeId, span: Span) {
    if let Some(info) = self.place_info(ctx, lhs) {
        if info.root_local.is_some() && !info.mutable {
            let name = info.root_name.unwrap_or_else(|| "binding".to_string());
            let kind = if info.is_const { "const" } else { "let" };
            self.err_pub(
                "E0204",
                format!("cannot assign to immutable `{}` binding `{}`", kind, name),
                span,
            );
        }
    }
}

fn check_receiver_assignable(&mut self, ctx: &mut FnCtx, base: NodeId, span: Span) {
    let module = ctx.module;
    let ty = self.module_infos[module].node_types[base.0 as usize].clone();
    if let Ty::Ref { is_const, .. } = ty.strip_refined() {
        if *is_const {
            self.err_pub(
                "E0204",
                "cannot mutate through `&const` reference",
                span,
            );
        }
        return;
    }
    self.check_assignable(ctx, base, span);
}

fn collect_let_pattern(
    &mut self,
    ctx: &mut FnCtx,
    pat: NodeId,
    ty: &Ty,
    mutable: bool,
    is_const: bool,
    out: &mut Vec<PatBind>,
    span: Span,
) {
    let pk = match self.loaded.modules[ctx.module].ast.pattern(pat).cloned() {
        Some(p) => p,
        None => return,
    };
    match pk {
        PatternKind::Wildcard => {}
        PatternKind::Path { qual, variant, sub } => {
            if variant.is_none() && matches!(sub, PatternSub::None) && qual.len() == 1 {
                out.push(PatBind {
                    name: qual[0].text.clone(),
                    ty: ty.clone(),
                    span: qual[0].span,
                    node: Some(pat),
                });
                self.set_expr_res(ctx.module, pat, Resolution::Local(LocalId(u32::MAX)));
                // Correct resolution is filled when the local is inserted.
                let _ = (mutable, is_const, span);
            } else if let PatternSub::Struct { fields, rest } = &sub {
                let module = ctx.module;
                let (def, sargs) = match ty.strip_refined() {
                    Ty::Struct { def, args } => (*def, args.clone()),
                    Ty::Error => return,
                    other => {
                        self.err_pub(
                            "E1004",
                            format!("struct pattern cannot match value of type `{}`", self.ty_str(other)),
                            self.span_of(module, pat),
                        );
                        return;
                    }
                };
                let info = match self.def_clone(def).kind {
                    DefKind::Struct(s) => s,
                    _ => return,
                };
                let subst_fields = self.fields_with_args_inst(&info.fields, def, &sargs);
                let mut seen: Vec<String> = Vec::new();
                for &fp in fields {
                    let fpv = match self.loaded.modules[module].ast.kind(fp).clone() {
                        NodeKind::FieldPat(f) => f,
                        _ => continue,
                    };
                    let Some(finfo) = subst_fields.iter().find(|f| f.name == fpv.name.text) else {
                        self.err_pub(
                            "E1004",
                            format!("struct `{}` has no field `{}`", info.name, fpv.name.text),
                            fpv.name.span,
                        );
                        continue;
                    };
                    if !finfo.is_pub && self.defs[def.0 as usize].module != module {
                        self.err_pub("E1003", format!("field `{}.{}` is private", info.name, finfo.name), fpv.name.span);
                    }
                    seen.push(fpv.name.text.clone());
                    if let Some(p) = fpv.pat {
                        self.collect_let_pattern(ctx, p, &finfo.ty, mutable, is_const, out, span);
                    } else {
                        out.push(PatBind {
                            name: fpv.name.text.clone(),
                            ty: finfo.ty.clone(),
                            span: fpv.name.span,
                            node: Some(fp),
                        });
                    }
                }
                if !*rest {
                    for f in &info.fields {
                        if !seen.contains(&f.name) {
                            self.err_pub(
                                "E1004",
                                format!(
                                    "pattern for `{}` is missing field `{}`; add `{}` or `..`",
                                    info.name, f.name, f.name
                                ),
                                self.span_of(module, pat),
                            );
                        }
                    }
                }
            } else {
                self.err_pub(
                    "E1004",
                    "refutable pattern is not allowed in a `let` binding",
                    self.span_of(ctx.module, pat),
                );
            }
        }
        PatternKind::Tuple(elems) => {
            for (i, e) in elems.iter().enumerate() {
                let ety = match ty {
                    Ty::Tuple(ts) => ts.get(i).cloned().unwrap_or(Ty::Error),
                    Ty::Error => Ty::Error,
                    _ => {
                        self.err_pub(
                            "E1004",
                            format!("tuple pattern cannot match value of type `{}`", self.ty_str(ty)),
                            self.span_of(ctx.module, pat),
                        );
                        Ty::Error
                    }
                };
                self.collect_let_pattern(ctx, *e, &ety, mutable, is_const, out, span);
            }
        }
        PatternKind::Error => {}
        _ => {
            self.err_pub(
                "E1004",
                "refutable pattern is not allowed in a `let` binding",
                self.span_of(ctx.module, pat),
            );
        }
    }
}

fn insert_local(
    &mut self,
    ctx: &mut FnCtx,
    name: &str,
    ty: Ty,
    mutable: bool,
    is_const: bool,
    span: Span,
    node: Option<NodeId>,
) -> LocalId {
    if name.is_empty() {
        return LocalId(u32::MAX);
    }
    let id = self.new_local_pub(
        ctx.module,
        Some(ctx.fn_node),
        name.to_string(),
        ty,
        mutable,
        is_const,
        span,
    );
    if let Some(last) = ctx.scopes.last_mut() {
        last.insert(name.to_string(), id);
    } else {
        ctx.scopes.push(HashMap::new());
        ctx.scopes.last_mut().unwrap().insert(name.to_string(), id);
    }
    if let Some(n) = node {
        self.set_expr_res(ctx.module, n, Resolution::Local(id));
    }
    id
}

fn require_bool(&mut self, ctx: &mut FnCtx, node: NodeId, ty: &Ty, what: &str) {
    if !matches!(ty, Ty::Bool | Ty::Error | Ty::IntLit | Ty::Never) {
        let sp = self.span_of(ctx.module, node);
        self.err_pub(
            "E0301",
            format!("{} must have type `bool`, found `{}`", what, self.ty_str(ty)),
            sp,
        );
    }
}

fn check_expr(&mut self, ctx: &mut FnCtx, node: NodeId, expected: Option<Ty>) -> Ty {
    let module = ctx.module;
    let ek = self.loaded.modules[module].ast.expr(node).clone();
    let span = self.span_of(module, node);
    match ek {
        ExprKind::Error => Ty::Error,
        ExprKind::IntLit { .. } | ExprKind::CharLit(_) => {
            if let Some(exp) = &expected {
                let mut target = exp.strip_refined().clone();
                loop {
                    match &target {
                        Ty::Optional(inner) => target = (**inner).strip_refined().clone(),
                        Ty::ErrorUnion(ok, _) => target = (**ok).strip_refined().clone(),
                        _ => break,
                    }
                }
                if matches!(target, Ty::Int(_)) {
                    let exp2 = target.clone();
                    if self.lit_value(module, node).is_some() {
                        if self.adapt_literal(module, node, &exp2) {
                            let t = self.expr_ty(module, node);
                            if !t.is_error() {
                                return t;
                            }
                            return Ty::Error;
                        }
                    }
                }
            }
            let v = self.lit_value(module, node);
            let ty = match v {
                Some(v) if IntTy::I32.fits(v) => Ty::Int(IntTy::I32),
                Some(v) if IntTy::U32.fits(v) => Ty::Int(IntTy::U32),
                Some(v) if IntTy::I64.fits(v) => Ty::Int(IntTy::I64),
                Some(v) if IntTy::U64.fits(v) => Ty::Int(IntTy::U64),
                Some(_) => {
                    self.err_pub("E1004", "integer literal does not fit in i64 or u64", span);
                    Ty::Error
                }
                None => Ty::Error,
            };
            self.set_literal_type(module, node, ty.clone());
            ty
        }
        ExprKind::FloatLit(_) => {
            let mut exp_base = expected.as_ref().map(|t| t.strip_refined().clone());
            loop {
                match exp_base.as_ref() {
                    Some(Ty::Optional(inner)) => exp_base = Some((**inner).strip_refined().clone()),
                    Some(Ty::ErrorUnion(ok, _)) => exp_base = Some((**ok).strip_refined().clone()),
                    _ => break,
                }
            }
            let ty = match exp_base.as_ref() {
                Some(Ty::Float(f)) => Ty::Float(*f),
                Some(Ty::Int(_)) | Some(Ty::Bool) => {
                    // Float literals do not implicitly become ints.
                    Ty::Float(FloatTy::F64)
                }
                _ => Ty::Float(FloatTy::F64),
            };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        ExprKind::StrLit(_) => {
            let ty = Ty::Slice { is_const: true, inner: Box::new(Ty::Int(IntTy::U8)) };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        ExprKind::BoolLit(_) => {
            self.set_expr_ty(module, node, Ty::Bool);
            Ty::Bool
        }
        ExprKind::NullLit => {
            if let Some(exp) = &expected {
                let base = exp.strip_refined();
                if matches!(base, Ty::Optional(_) | Ty::CPtr) {
                    let t = exp.clone();
                    self.set_expr_ty(module, node, t.clone());
                    return t;
                }
            }
            self.err_pub(
                "E1004",
                "cannot infer the type of `null`; add an explicit optional or `c_ptr` type annotation",
                span,
            );
            Ty::Error
        }
        ExprKind::SelfExpr => {
            self.not_impl_pub("M6", "`self` expressions in methods", span);
            Ty::Error
        }
        ExprKind::Path { qual, args } => {
            if !args.is_empty() {
                self.not_impl_pub("M10", "generic arguments on values", span);
            }
            self.check_path_value(ctx, node, &qual, span)
        }
        ExprKind::StructLit { qual, args, fields, rest } => {
            self.check_struct_lit(ctx, node, &qual, &args, &fields, rest, &expected, span)
        }
        ExprKind::Tuple(elems) => {
            let exp_elems = match expected.as_ref().map(|t| t.strip_refined()) {
                Some(Ty::Tuple(ts)) => Some(ts.clone()),
                _ => None,
            };
            let mut tys = Vec::new();
            for (i, &e) in elems.iter().enumerate() {
                let e_exp = exp_elems.as_ref().and_then(|ts| ts.get(i).cloned());
                let t = self.check_expr(ctx, e, e_exp);
                let t = self.finalize_pub(module, e, &t);
                self.reject_escaping_callable(module, e, &t, "a tuple value");
                if let Some(ex) = exp_elems.as_ref().and_then(|ts| ts.get(i)) {
                    self.check_implicit_copy(module, e, ex);
                    if !self.coerce_pub(ctx, e, &t, ex) {
                        let sp = self.span_of(module, e);
                        self.mismatch(sp, ex, &t);
                    }
                } else {
                    self.check_implicit_copy(module, e, &t);
                }
                tys.push(t);
            }
            let ty = if tys.is_empty() { Ty::Unit } else { Ty::Tuple(tys) };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        ExprKind::ArrayLit(elems) => self.check_array_lit(ctx, node, &elems, &expected, span),
        ExprKind::Unary { op, expr } => self.check_unary(ctx, node, op, expr, &expected, span),
        ExprKind::Binary { op, lhs, rhs, op_span } => {
            self.check_binary(ctx, node, op, lhs, rhs, op_span, &expected, span)
        }
        ExprKind::Cast { expr, ty, kind: _ } => {
            let target = self.resolve_type_pub(module, ty);
            let src = self.check_expr(ctx, expr, None);
            let src = self.finalize_pub(module, expr, &src);
            self.reject_escaping_callable(module, expr, &src, "a cast");
            let _ = src;
            self.set_expr_ty(module, node, target.clone());
            target
        }
        ExprKind::Call { callee, args } => self.check_call(ctx, node, callee, &args, &expected, span),
        ExprKind::Field { base, name } => self.check_field(ctx, node, base, &name, &expected, span),
        ExprKind::TupleIndex { base, index } => {
            let bt = self.check_expr(ctx, base, None);
            let bt = self.finalize_pub(module, base, &bt);
            let bt = bt.deref_for_access().clone();
            let ty = match bt.strip_refined() {
                Ty::Tuple(ts) => match ts.get(index as usize) {
                    Some(t) => t.clone(),
                    None => {
                        self.err_pub(
                            "E1004",
                            format!("tuple index `{}` is out of range for tuple of length {}", index, ts.len()),
                            span,
                        );
                        Ty::Error
                    }
                },
                Ty::Error => Ty::Error,
                other => {
                    self.err_pub(
                        "E1004",
                        format!("cannot index tuple field `.{}` on type `{}`", index, self.ty_str(other)),
                        span,
                    );
                    Ty::Error
                }
            };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        ExprKind::Index { base, index } => {
            let bt = self.check_expr(ctx, base, None);
            let bt = self.finalize_pub(module, base, &bt);
            let bt = bt.deref_for_access().clone();
            if let Ty::Pool(inner) = bt.strip_refined() {
                let elem = (**inner).clone();
                let hty = Ty::Handle(Box::new(elem.clone()));
                let it = self.check_expr(ctx, index, Some(hty.clone()));
                let it = self.finalize_pub(module, index, &it);
                if !it.is_error() && it.strip_refined() != &hty {
                    let sp = self.span_of(module, index);
                    self.err_pub(
                        "E0303",
                        format!(
                            "pool index must have type `{}`, found `{}`",
                            self.ty_str(&hty),
                            self.ty_str(&it)
                        ),
                        sp,
                    );
                }
                self.set_expr_ty(module, node, elem.clone());
                return elem;
            }
            let it = self.check_expr(ctx, index, Some(Ty::Int(IntTy::I64)));
            let it = self.finalize_pub(module, index, &it);
            if !it.is_int() && !it.is_error() {
                let sp = self.span_of(module, index);
                self.err_pub(
                    "E0303",
                    format!("array index must have an integer type, found `{}`", self.ty_str(&it)),
                    sp,
                );
            }
            let ty = match bt.strip_refined() {
                Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } | Ty::Slice { inner: elem, .. } => {
                    (**elem).clone()
                }
                Ty::Error => Ty::Error,
                other => {
                    self.err_pub(
                        "E1004",
                        format!("cannot index value of type `{}`", self.ty_str(other)),
                        span,
                    );
                    Ty::Error
                }
            };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        ExprKind::Slice { base, lo, hi, inclusive: _ } => {
            let bt = self.check_expr(ctx, base, None);
            let bt = self.finalize_pub(module, base, &bt);
            let bt = bt.deref_for_access().clone();
            for b in [lo, hi].into_iter().flatten() {
                let t = self.check_expr(ctx, b, Some(Ty::Int(IntTy::I64)));
                let t = self.finalize_pub(module, b, &t);
                if !t.is_int() && !t.is_error() {
                    let sp = self.span_of(module, b);
                    self.err_pub(
                        "E0303",
                        format!("slice bound must have an integer type, found `{}`", self.ty_str(&t)),
                        sp,
                    );
                }
            }
            let ty = match bt.strip_refined() {
                Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } => {
                    Ty::Slice { is_const: false, inner: elem.clone() }
                }
                Ty::Slice { is_const, inner } => {
                    Ty::Slice { is_const: *is_const, inner: inner.clone() }
                }
                Ty::Error => Ty::Error,
                other => {
                    self.err_pub(
                        "E1004",
                        format!("cannot slice value of type `{}`", self.ty_str(other)),
                        span,
                    );
                    Ty::Error
                }
            };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        ExprKind::Try(inner) => {
            if ctx.contract.is_some() || ctx.in_assert || ctx.spec_body {
                self.err_pub("E0808", "`?` is not allowed in a pure contract/assert expression", span);
            }
            if ctx.defer_depth > 0 {
                self.err_pub("E0703", "`?` propagation is not allowed inside a `defer` body", span);
            }
            let it = self.check_expr(ctx, inner, None);
            let it = self.finalize_pub(module, inner, &it);
            let ty = match it.strip_refined() {
                Ty::Optional(t) => {
                    match ctx.ret.strip_refined() {
                        Ty::Optional(_) | Ty::Error => {}
                        _ => {
                            self.err_pub(
                                "E1004",
                                format!(
                                    "`?` on `{}` requires the enclosing function to return an optional type, found `{}`",
                                    self.ty_str(&it),
                                    self.ty_str(&ctx.ret)
                                ),
                                span,
                            );
                        }
                    }
                    (**t).clone()
                }
                Ty::ErrorUnion(t, e) => {
                    let ok_ret = match ctx.ret.strip_refined() {
                        Ty::ErrorUnion(_, re) if re == e => true,
                        Ty::Error => true,
                        _ => false,
                    };
                    if !ok_ret {
                        self.err_pub(
                            "E1004",
                            format!(
                                "`?` on `{}` requires the enclosing function to return `U ! {}` with the exact error type, found `{}`",
                                self.ty_str(&it),
                                self.ty_str(e),
                                self.ty_str(&ctx.ret)
                            ),
                            span,
                        );
                    }
                    (**t).clone()
                }
                Ty::Error => Ty::Error,
                other => {
                    self.err_pub(
                        "E1004",
                        format!("`?` requires an optional or error-union value, found `{}`", self.ty_str(other)),
                        span,
                    );
                    Ty::Error
                }
            };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        ExprKind::Bang(inner) => {
            if ctx.contract.is_some() || ctx.in_assert || ctx.spec_body {
                self.err_pub("E0808", "`!` is not allowed in a pure contract/assert expression", span);
            }
            let it = self.check_expr(ctx, inner, None);
            let it = self.finalize_pub(module, inner, &it);
            let ty = match it.strip_refined() {
                Ty::Optional(t) => (**t).clone(),
                Ty::ErrorUnion(t, _) => (**t).clone(),
                Ty::Error => Ty::Error,
                other => {
                    self.err_pub(
                        "E1004",
                        format!("`!` requires an optional or error-union value, found `{}`", self.ty_str(other)),
                        span,
                    );
                    Ty::Error
                }
            };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        ExprKind::TypeApply { base, args } => {
            let _ = (base, args);
            self.not_impl_pub("M10", "generic value application (`.[...]`)", span);
            Ty::Error
        }
        ExprKind::Closure { params, body } => {
            let (ty, _info) = self.check_closure_expr(ctx, node, &params, body, expected.as_ref(), span);
            ty
        }
        ExprKind::Quant { var, lo, hi, body, .. } => {
            let hi_ty = self.check_expr(ctx, hi, None);
            let hi_ty = self.finalize_pub(module, hi, &hi_ty);
            let lo_ty = self.check_expr(ctx, lo, if hi_ty.is_int() { Some(hi_ty.clone()) } else { None });
            let lo_ty = self.finalize_pub(module, lo, &lo_ty);
            let bound_ty = if hi_ty.is_int() { hi_ty.clone() } else { lo_ty.clone() };
            if !lo_ty.is_int() && !lo_ty.is_error() {
                let sp = self.span_of(module, lo);
                self.err_pub(
                    "E0303",
                    format!("quantifier bound must have an integer type, found `{}`", self.ty_str(&lo_ty)),
                    sp,
                );
            }
            if !hi_ty.is_int() && !hi_ty.is_error() {
                let sp = self.span_of(module, hi);
                self.err_pub(
                    "E0303",
                    format!("quantifier bound must have an integer type, found `{}`", self.ty_str(&hi_ty)),
                    sp,
                );
            }
            ctx.scopes.push(HashMap::new());
            self.insert_local(
                ctx,
                &var.text,
                bound_ty,
                false,
                false,
                var.span,
                None,
            );
            let body_ty = self.check_expr(ctx, body, Some(Ty::Bool));
            let body_ty = self.finalize_pub(module, body, &body_ty);
            self.require_bool(ctx, body, &body_ty, "quantifier body");
            ctx.scopes.pop();
            self.set_expr_ty(module, node, Ty::Bool);
            Ty::Bool
        }
        ExprKind::If { let_pat, cond, then_block, else_branch } => {
            self.check_if(ctx, node, let_pat, cond, then_block, else_branch, &expected, span)
        }
        ExprKind::Match { scrut, arms } => self.check_match(ctx, node, scrut, &arms, &expected, span),
        ExprKind::While { let_pat, cond, contracts, body } => {
            if !contracts.is_empty() {
                let cond_span = self.span_of(module, cond);
                let hdr = Span { source: span.source, start: span.start, end: cond_span.end.max(span.start) };
                self.check_loop_contracts(ctx, &contracts, hdr);
            }
            if let Some(pat) = let_pat {
                let ct = self.check_expr(ctx, cond, None);
                let ct = self.finalize_pub(module, cond, &ct);
                ctx.scopes.push(HashMap::new());
                let mut cov = Coverage::default();
                let mut binds = Vec::new();
                self.check_match_pattern(ctx, pat, &ct, &mut binds, &mut cov);
                for b in binds {
                    self.insert_local(ctx, &b.name, b.ty, false, false, b.span, b.node);
                }
                ctx.loop_depth += 1;
                let _ = self.check_block(ctx, body, Some(Ty::Unit));
                ctx.loop_depth -= 1;
                ctx.scopes.pop();
            } else {
                let t = self.check_expr(ctx, cond, Some(Ty::Bool));
                let t = self.finalize_pub(module, cond, &t);
                self.require_bool(ctx, cond, &t, "`while` condition");
                ctx.loop_depth += 1;
                let _ = self.check_block(ctx, body, Some(Ty::Unit));
                ctx.loop_depth -= 1;
            }
            self.set_expr_ty(module, node, Ty::Unit);
            Ty::Unit
        }
        ExprKind::For { binding, iter, range_end, contracts, body } => {
            self.check_for(ctx, node, &binding, iter, range_end, contracts, body, span)
        }
        ExprKind::Loop { body } => {
            ctx.loop_depth += 1;
            let _ = self.check_block(ctx, body, Some(Ty::Unit));
            ctx.loop_depth -= 1;
            self.set_expr_ty(module, node, Ty::Unit);
            Ty::Unit
        }
        ExprKind::Block(body) => {
            let t = self.check_block(ctx, body, expected.clone());
            let t = self.finalize_pub(module, node, &t);
            self.set_expr_ty(module, node, t.clone());
            t
        }
        ExprKind::Return(expr) => {
            self.check_contract_jump_purity(ctx, "`return`", span);
            if ctx.defer_depth > 0 {
                self.err_pub("E0703", "`return` is not allowed inside a `defer` body", span);
            }
            let ret = ctx.ret.clone();
            match expr {
                Some(e) => {
                    let is_ctor = matches!(
                        self.loaded.modules[module].ast.expr(e),
                        ExprKind::Call { callee, .. }
                            if matches!(
                                self.loaded.modules[module].ast.expr(*callee),
                                ExprKind::Path { qual, .. }
                                    if qual.len() == 1
                                        && matches!(qual[0].text.as_str(), "Ok" | "Err")
                            )
                    );
                    let check_exp = match ret.strip_refined() {
                        Ty::ErrorUnion(ok, err) if ok != err && !is_ctor => Some((**ok).clone()),
                        _ => Some(ret.clone()),
                    };
                    let t = self.check_expr(ctx, e, check_exp);
                    let t = self.finalize_pub(module, e, &t);
                    self.reject_escaping_callable(module, e, &t, "a return value");
                    if !self.coerce_pub(ctx, e, &t, &ret) {
                        let sp = self.span_of(module, e);
                        self.mismatch(sp, &ret, &t);
                    }
                    if Self::is_endpoint_ty(&ret) {
                        self.mark_moved_node(ctx, e);
                    }
                }
                None => {
                    if !matches!(ret, Ty::Unit | Ty::Error) {
                        self.err_pub(
                            "E1004",
                            format!(
                                "`return` without a value in function returning `{}`",
                                self.ty_str(&ret)
                            ),
                            span,
                        );
                    }
                }
            }
            self.set_expr_ty(module, node, Ty::Never);
            Ty::Never
        }
        ExprKind::Bail { expr, target, target_span } => {
            self.check_contract_jump_purity(ctx, "`bail`", span);
            if ctx.defer_depth > 0 {
                self.err_pub("E0703", "`bail` is not allowed inside a `defer` body", span);
            }
            let target_name = target.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("::");
            let target_ret = match self.lookup_path_item(module, &target, target_span) {
                Some(ScopeItem::Def(mut def)) => {
                    if let Some((orig, concrete)) = self.current_self_target {
                        if def == orig {
                            def = concrete;
                        }
                    }
                    self.set_expr_res(module, node, Resolution::Def(def));
                    match self.def_clone(def).kind {
                        DefKind::Fn(f) => Some(f.ret),
                        _ => {
                            self.err_pub(
                                "E1004",
                                format!("`bail ... to {}` target is not a function", target_name),
                                target_span,
                            );
                            None
                        }
                    }
                }
                Some(ScopeItem::Builtin(_)) => {
                    self.err_pub(
                        "E1004",
                        format!("`bail ... to {}` target is not a function", target_name),
                        target_span,
                    );
                    None
                }
                None => None,
            };
            if let Some(tr) = target_ret {
                let t = self.check_expr(ctx, expr, Some(tr.clone()));
                let t = self.finalize_pub(module, expr, &t);
                if !self.coerce_pub(ctx, expr, &t, &tr) {
                    let sp = self.span_of(module, expr);
                    self.mismatch(sp, &tr, &t);
                }
            } else {
                let _ = self.check_expr(ctx, expr, None);
            }
            self.set_expr_ty(module, node, Ty::Never);
            Ty::Never
        }
        ExprKind::Break(expr) => {
            self.check_contract_jump_purity(ctx, "`break`", span);
            if ctx.defer_depth > 0 {
                self.err_pub("E0703", "`break` is not allowed inside a `defer` body", span);
            }
            if let Some(e) = expr {
                let _ = self.check_expr(ctx, e, None);
            }
            if ctx.loop_depth == 0 {
                self.err_pub("E1004", "`break` outside of a loop", span);
            }
            self.set_expr_ty(module, node, Ty::Never);
            Ty::Never
        }
        ExprKind::Continue => {
            self.check_contract_jump_purity(ctx, "`continue`", span);
            if ctx.defer_depth > 0 {
                self.err_pub("E0703", "`continue` is not allowed inside a `defer` body", span);
            }
            if ctx.loop_depth == 0 {
                self.err_pub("E1004", "`continue` outside of a loop", span);
            }
            self.set_expr_ty(module, node, Ty::Never);
            Ty::Never
        }
        ExprKind::Builtin(b) => self.check_builtin_expr(ctx, node, b, &expected, span),
    }
}

fn check_array_lit(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    elems: &ArrayElems,
    expected: &Option<Ty>,
    span: Span,
) -> Ty {
    let module = ctx.module;
    let exp_elem = match expected.as_ref().map(|t| t.strip_refined()) {
        Some(Ty::Array { elem, .. }) => Some((**elem).clone()),
        Some(Ty::ArraySeq { elem, .. }) => Some((**elem).clone()),
        Some(Ty::Slice { inner, .. }) => Some((**inner).clone()),
        _ => None,
    };
    let bounded_cap = match expected.as_ref().map(|t| t.strip_refined()) {
        Some(Ty::ArraySeq { kind: SeqKindTy::Bounded(Some(cap)), .. }) => cap.eval().and_then(|v| u64::try_from(v).ok()).or(Some(0)),
        _ => None,
    };
    let mut elem_ty = exp_elem;
    match elems {
        ArrayElems::List(items) => {
            if let Some(cap) = bounded_cap {
                if items.len() as u64 > cap {
                    self.err_pub(
                        "E1001",
                        format!(
                            "array literal has {} elements, exceeding bounded capacity {}",
                            items.len(),
                            cap
                        ),
                        span,
                    );
                }
            }
            for &it in items {
                let t = self.check_expr(ctx, it, elem_ty.clone());
                let t = self.finalize_pub(module, it, &t);
                self.reject_escaping_callable(module, it, &t, "an array value");
                match &elem_ty {
                    None => elem_ty = Some(t),
                    Some(et) => {
                        if !self.can_coerce_pub(&t, et) {
                            if matches!(t, Ty::IntLit) {
                                let _ = self.coerce_pub(ctx, it, &t, et);
                            } else {
                                let sp = self.span_of(module, it);
                                self.mismatch(sp, et, &t);
                            }
                        }
                    }
                }
            }
            let elem = match elem_ty {
                Some(e) => e,
                None => match expected.as_ref().map(|t| t.strip_refined()) {
                    Some(Ty::Array { elem, .. }) | Some(Ty::ArraySeq { elem, .. }) => (**elem).clone(),
                    _ => {
                        self.err_pub("E1004", "cannot infer element type of empty array literal", span);
                        Ty::Error
                    }
                },
            };
            if let ArrayElems::List(items) = elems {
                for &it in items {
                    self.check_implicit_copy(module, it, &elem);
                }
            }
            let ty = match expected.as_ref().map(|t| t.strip_refined()) {
                Some(Ty::ArraySeq { kind, .. }) => {
                    Ty::ArraySeq { elem: Box::new(elem), kind: kind.clone() }
                }
                Some(Ty::Slice { is_const, .. }) => {
                    Ty::Slice { is_const: *is_const, inner: Box::new(elem) }
                }
                _ => Ty::Array { elem: Box::new(elem), len: ConstVal::Lit(items.len() as i128) },
            };
            if matches!(ty, Ty::ArraySeq { .. }) && (ctx.contract.is_some() || ctx.in_assert) {
                self.check_contract_alloc_purity(ctx, "array", span);
            }
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        ArrayElems::Repeat(value, count) => {
            let t = self.check_expr(ctx, *value, elem_ty.clone());
            let t = self.finalize_pub(module, *value, &t);
            self.reject_escaping_callable(module, *value, &t, "an array value");
            self.check_implicit_copy(module, *value, &t);
            let saved = self.enter_fragment_scope(ctx);
            let const_val = self.eval_const_val(module, *count);
            self.fragment_locals = saved;
            if let Some(v) = &const_val {
                self.record_fragment_result(module, "array-repeat", self.span_of(module, *count), v);
            }
            let len_val = match const_val {
                Some(v) => match v.eval() {
                    Some(n) => {
                        if n < 0 {
                            self.err_pub(
                                "E0804",
                                "array repeat count cannot be negative",
                                self.span_of(module, *count),
                            );
                        }
                        ConstVal::Lit(n.max(0))
                    }
                    None => v,
                },
                None => {
                    self.err_pub(
                        "E0804",
                        "array repeat count is not a compile-time constant from the decidable fragment",
                        self.span_of(module, *count),
                    );
                    ConstVal::Lit(0)
                }
            };
            if let Some(cap) = bounded_cap {
                if let Some(n) = len_val.eval() {
                    if n as u64 > cap {
                        self.err_pub(
                            "E1001",
                            format!(
                                "array repeat count {} exceeds bounded capacity {}",
                                n, cap
                            ),
                            span,
                        );
                    }
                }
            }
            let t = if let Some(et) = elem_ty {
                if !self.coerce_pub(ctx, *value, &t, &et) {
                    self.mismatch(self.span_of(module, *value), &et, &t);
                }
                et
            } else { t };
            let ty = match expected.as_ref().map(|t| t.strip_refined()) {
                Some(Ty::ArraySeq { kind, .. }) => {
                    Ty::ArraySeq { elem: Box::new(t), kind: kind.clone() }
                }
                _ => Ty::Array { elem: Box::new(t), len: len_val },
            };
            if matches!(ty, Ty::ArraySeq { .. }) && (ctx.contract.is_some() || ctx.in_assert) {
                self.check_contract_alloc_purity(ctx, "array", span);
            }
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
    }
}

fn check_unary(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    op: UnaryOp,
    expr: NodeId,
    expected: &Option<Ty>,
    span: Span,
) -> Ty {
    let module = ctx.module;
    if op == UnaryOp::Neg {
        // Handle negative integer literals as a single untyped constant so
        // that `-128` adapts to `i8` and `-2147483648` to `i32`.
        let is_literal = matches!(
            self.loaded.modules[module].ast.kind(expr),
            NodeKind::Expr(ExprKind::IntLit { .. }) | NodeKind::Expr(ExprKind::CharLit(_))
        );
        if is_literal && self.lit_value(module, node).is_some() {
            if let Some(exp) = expected {
                let target = exp.strip_refined().clone();
                if matches!(target, Ty::Int(_)) {
                    if self.adapt_literal(module, node, &target) {
                        let t = self.expr_ty(module, node);
                        if !t.is_error() {
                            return t;
                        }
                        return Ty::Error;
                    }
                }
            }
            let ty = match self.lit_value(module, node) {
                Some(v) if IntTy::I32.fits(v) => Ty::Int(IntTy::I32),
                Some(v) if v >= i64::MIN as i128 && v <= i64::MAX as i128 => Ty::Int(IntTy::I64),
                Some(v) if v >= 0 && v <= u64::MAX as i128 => Ty::Int(IntTy::U64),
                _ => Ty::Error,
            };
            self.set_literal_type(module, node, ty.clone());
            return ty;
        }
    }
    let saved_suppress = if op == UnaryOp::Deref {
        if let Some(cc) = ctx.contract.as_mut() {
            let prev = cc.suppress_deref;
            cc.suppress_deref = true;
            Some(prev)
        } else {
            None
        }
    } else { None };
    let t = self.check_expr(ctx, expr, expected.clone());
    if let Some(prev) = saved_suppress {
        if let Some(cc) = ctx.contract.as_mut() {
            cc.suppress_deref = prev;
        }
    }
    let t = self.finalize_pub(module, expr, &t);
    let ty = match op {
        UnaryOp::Neg => {
            if matches!(t.strip_refined(), Ty::TypeParam { .. }) {
                t
            } else if !t.is_numeric() && !t.is_error() {
                self.err_pub(
                    "E0303",
                    format!("cannot negate value of type `{}`", self.ty_str(&t)),
                    span,
                );
                Ty::Error
            } else {
                t
            }
        }
        UnaryOp::Not => {
            self.require_bool(ctx, expr, &t, "`!` operand");
            Ty::Bool
        }
        UnaryOp::BitNot => {
            if matches!(t.strip_refined(), Ty::TypeParam { .. }) {
                t
            } else if !t.is_int() && !t.is_error() {
                self.err_pub(
                    "E0303",
                    format!("cannot apply `~` to value of type `{}`", self.ty_str(&t)),
                    span,
                );
                Ty::Error
            } else {
                t
            }
        }
        UnaryOp::Deref => match t.strip_refined() {
            Ty::Ref { inner, .. } => (**inner).clone(),
            Ty::Error => Ty::Error,
            other => {
                self.err_pub(
                    "E1004",
                    format!("cannot dereference value of type `{}`", self.ty_str(other)),
                    span,
                );
                Ty::Error
            }
        },
        UnaryOp::Addr | UnaryOp::AddrConst => {
            let is_const = op == UnaryOp::AddrConst;
            if !is_const {
                if let Some(info) = self.place_info(ctx, expr) {
                    if !info.mutable && !info.is_const {
                        let name = info.root_name.clone().unwrap_or_else(|| "binding".to_string());
                        let callee = ctx.borrow_argument.as_ref().filter(|(arg, _)| *arg == node)
                            .map(|(_, name)| format!("`{name}`")).unwrap_or_else(|| "the callee".into());
                        let d = levy_diag::Diagnostic::error(
                            "E0205",
                            format!(
                                "cannot take mutable reference `&{}` to immutable `let` binding",
                                name
                            ),
                            span,
                        )
                        .label(info.decl_span, "declared `let` (immutable) here")
                        .primary_label(
                            span,
                            format!("mutable borrow `&{}` requires `var`", self.ty_str(&info.ty)),
                        )
                        .help(format!(
                            "change `let {}` to `var {}`, or accept `&const {}` if {callee} only reads it",
                            name, name, self.ty_str(&info.ty)
                        ));
                        self.diagnostics.push(d);
                    } else if !info.mutable && info.is_const {
                        let name = info.root_name.clone().unwrap_or_else(|| "binding".to_string());
                        self.err_pub(
                            "E0205",
                            format!(
                                "cannot take mutable reference `&{}` to immutable `const` binding",
                                name
                            ),
                            span,
                        );
                    }
                }
            }
            Ty::Ref { is_const, inner: Box::new(t) }
        }
    };
    self.set_expr_ty(module, node, ty.clone());
    ty
}

fn check_binary(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    op: BinOp,
    lhs: NodeId,
    rhs: NodeId,
    op_span: Span,
    expected: &Option<Ty>,
    span: Span,
) -> Ty {
    let module = ctx.module;
    if op == BinOp::Coalesce {
        let lt = self.check_expr(ctx, lhs, None);
        let lt = self.finalize_pub(module, lhs, &lt);
        let inner = match lt.strip_refined() {
            Ty::Optional(t) => (**t).clone(),
            Ty::ErrorUnion(ok, _) => (**ok).clone(),
            Ty::Error => Ty::Error,
            other => {
                self.err_pub(
                    "E1004",
                    format!(
                        "left operand of `??` must be an optional or error union, found `{}`",
                        self.ty_str(other)
                    ),
                    op_span,
                );
                Ty::Error
            }
        };
        if !inner.is_error() {
            let rt = self.check_expr(ctx, rhs, Some(inner.clone()));
            let rt = self.finalize_pub(module, rhs, &rt);
            if !matches!(rt, Ty::Never | Ty::Error) && !self.coerce_pub(ctx, rhs, &rt, &inner) {
                let sp = self.span_of(module, rhs);
                self.mismatch(sp, &inner, &rt);
            }
        } else {
            let _ = self.check_expr(ctx, rhs, None);
        }
        self.set_expr_ty(module, node, inner.clone());
        return inner;
    }
    if op == BinOp::And || op == BinOp::Or {
        let lt = self.check_expr(ctx, lhs, Some(Ty::Bool));
        let lt = self.finalize_pub(module, lhs, &lt);
        if !matches!(lt.strip_refined(), Ty::TypeParam { .. }) {
            self.require_bool(ctx, lhs, &lt, "logical operand");
        }
        let rt = self.check_expr(ctx, rhs, Some(Ty::Bool));
        let rt = self.finalize_pub(module, rhs, &rt);
        if !matches!(rt.strip_refined(), Ty::TypeParam { .. }) {
            self.require_bool(ctx, rhs, &rt, "logical operand");
        }
        self.set_expr_ty(module, node, Ty::Bool);
        return Ty::Bool;
    }
    let lhs_lit = self.is_literalish(module, lhs);
    let rhs_lit = self.is_literalish(module, rhs);
    let lt;
    let rt;
    if lhs_lit && rhs_lit {
        let target = match expected.as_ref().map(|t| t.strip_refined()) {
            Some(Ty::Int(i)) => Some(Ty::Int(*i)),
            Some(Ty::Float(f)) => Some(Ty::Float(*f)),
            _ => None,
        };
        let lt0 = self.check_expr(ctx, lhs, target.clone());
        let rt0 = self.check_expr(ctx, rhs, target.clone());
        lt = self.finalize_pub(module, lhs, &lt0);
        rt = self.finalize_pub(module, rhs, &rt0);
    } else if lhs_lit && !rhs_lit {
        let rt0 = self.check_expr(ctx, rhs, None);
        rt = self.finalize_pub(module, rhs, &rt0);
        let hint = if rt.is_numeric() { Some(rt.clone()) } else { None };
        let lt0 = self.check_expr(ctx, lhs, hint);
        lt = self.finalize_pub(module, lhs, &lt0);
    } else if rhs_lit && !lhs_lit {
        let lt0 = self.check_expr(ctx, lhs, None);
        lt = self.finalize_pub(module, lhs, &lt0);
        let hint = if lt.is_numeric() { Some(lt.clone()) } else { None };
        let rt0 = self.check_expr(ctx, rhs, hint);
        rt = self.finalize_pub(module, rhs, &rt0);
    } else {
        let lt0 = self.check_expr(ctx, lhs, None);
        lt = self.finalize_pub(module, lhs, &lt0);
        let rt0 = self.check_expr(ctx, rhs, None);
        rt = self.finalize_pub(module, rhs, &rt0);
    }

    let has_type_param = matches!(lt.strip_refined(), Ty::TypeParam { .. })
        || matches!(rt.strip_refined(), Ty::TypeParam { .. });
    let result = match op {
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            if has_type_param && !lt.is_error() && !rt.is_error() {
                Ty::Bool
            } else {
            if lt.is_int() && rt.is_int() {
                match (lt.as_int(), rt.as_int()) {
                    (Some(a), Some(b)) if a != b => {
                        self.mixed_width_error(module, lhs, rhs, op_span, &lt, &rt, op);
                    }
                    _ => {}
                }
            } else if matches!((&lt, &rt), (Ty::Float(a), Ty::Float(b)) if a == b) {
                // okay
            } else if !lt.is_error() && !rt.is_error() {
                self.err_pub(
                    "E0303",
                    format!(
                        "cannot compare `{}` and `{}` with `{}`",
                        self.ty_str(&lt),
                        self.ty_str(&rt),
                        op.symbol()
                    ),
                    span,
                );
            }
            Ty::Bool
            }
        }
        BinOp::Eq | BinOp::Ne => {
            if self.callable_value_kind(module, lhs, &lt) {
                self.reject_escaping_callable(module, lhs, &lt, "a comparison");
            } else if self.callable_value_kind(module, rhs, &rt) {
                self.reject_escaping_callable(module, rhs, &rt, "a comparison");
            }
            if has_type_param {
                // deferred to monomorphization
            } else
            if lt.is_error() || rt.is_error() {
                // already diagnosed
            } else if lt.is_int() && rt.is_int() {
                if lt.as_int() != rt.as_int() {
                    self.mixed_width_error(module, lhs, rhs, op_span, &lt, &rt, op);
                }
            } else if self.can_coerce_pub(&lt, &rt) || self.can_coerce_pub(&rt, &lt) {
                // structural equality is permitted for equal types
            } else {
                self.err_pub(
                    "E0303",
                    format!(
                        "cannot compare `{}` and `{}` with `{}`",
                        self.ty_str(&lt),
                        self.ty_str(&rt),
                        op.symbol()
                    ),
                    span,
                );
            }
            Ty::Bool
        }
        BinOp::Shl | BinOp::Shr => {
            if has_type_param {
                lt.clone()
            } else if !lt.is_int() && !lt.is_error() {
                self.err_pub(
                    "E0303",
                    format!("shift left operand must be an integer, found `{}`", self.ty_str(&lt)),
                    span,
                );
                Ty::Error
            } else if !rt.is_int() && !rt.is_error() {
                self.err_pub(
                    "E0303",
                    format!("shift amount must be an integer, found `{}`", self.ty_str(&rt)),
                    span,
                );
                Ty::Error
            } else {
                lt.clone()
            }
        }
        _ => {
            if has_type_param && !lt.is_error() && !rt.is_error() {
                if matches!(lt.strip_refined(), Ty::TypeParam { .. }) { lt.clone() } else { rt.clone() }
            } else if lt.is_error() || rt.is_error() {
                Ty::Error
            } else if !lt.is_numeric() || !rt.is_numeric() {
                self.err_pub(
                    "E0303",
                    format!(
                        "operator `{}` cannot be applied to `{}` and `{}`",
                        op.symbol(),
                        self.ty_str(&lt),
                        self.ty_str(&rt)
                    ),
                    span,
                );
                Ty::Error
            } else if lt.as_int().is_some() && rt.as_int().is_some() {
                if lt.as_int() != rt.as_int() {
                    self.mixed_width_error(module, lhs, rhs, op_span, &lt, &rt, op);
                    Ty::Error
                } else {
                    lt.clone()
                }
            } else if let (Ty::Float(a), Ty::Float(b)) = (&lt, &rt) {
                if a != b {
                    self.mixed_width_error(module, lhs, rhs, op_span, &lt, &rt, op);
                    Ty::Error
                } else {
                    lt.clone()
                }
            } else {
                self.mixed_width_error(module, lhs, rhs, op_span, &lt, &rt, op);
                Ty::Error
            }
        }
    };
    self.set_expr_ty(module, node, result.clone());
    result
}

fn mixed_width_error(&mut self, module: usize, lhs: NodeId, rhs: NodeId, span: Span, lt: &Ty, rt: &Ty, op: BinOp) {
    let verb = match op {
        BinOp::Add | BinOp::AddWrap => "add",
        BinOp::Sub | BinOp::SubWrap => "subtract",
        BinOp::Mul | BinOp::MulWrap => "multiply",
        BinOp::Div => "divide",
        BinOp::Rem => "take the remainder of",
        BinOp::Shl | BinOp::Shr => "shift",
        BinOp::BitAnd => "combine",
        BinOp::BitOr => "combine",
        BinOp::BitXor => "combine",
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => "compare",
        _ => "combine",
    };
    let l = self.ty_str(lt);
    let r = self.ty_str(rt);
    let sym = op.symbol();
    let a = self.source_text_for(module, lhs);
    let b = self.source_text_for(module, rhs);
    let common = if lt.is_int() && rt.is_int() { "i64" } else { "f64" };
    let d = levy_diag::Diagnostic::error(
        "E0302",
        format!("cannot {} `{}` and `{}` without an explicit cast", verb, l, r),
        span,
    )
    .label(self.span_of(module, lhs), format!("`{l}`"))
    .primary_label(span, "")
    .label(self.span_of(module, rhs), format!("`{r}`"))
    .note("Levy performs arithmetic at exact operand widths and never widens signed/unsigned implicitly")
    .help(format!(
        "cast explicitly, e.g., `({a} as {common}) {sym} ({b} as {common})` or `{a} {sym} ({b} as {l})`"
    ));
    self.diagnostics.push(d);
}

fn bin_type_error(&mut self, span: Span, lt: &Ty, rt: &Ty, op: AssignOp) {
    let _ = op;
    self.err_pub(
        "E0302",
        format!(
            "cannot assign value of type `{}` to `{}` without an explicit cast",
            self.ty_str(rt),
            self.ty_str(lt)
        ),
        span,
    );
}

fn is_literalish(&self, module: usize, node: NodeId) -> bool {
    match self.loaded.modules[module].ast.kind(node) {
        NodeKind::Expr(ExprKind::IntLit { .. })
        | NodeKind::Expr(ExprKind::CharLit(_))
        | NodeKind::Expr(ExprKind::FloatLit(_)) => true,
        NodeKind::Expr(ExprKind::Unary { op: UnaryOp::Neg, expr }) => {
            self.is_literalish(module, *expr)
        }
        NodeKind::Expr(ExprKind::Unary { op: UnaryOp::BitNot, expr }) => {
            self.is_literalish(module, *expr)
        }
        _ => false,
    }
}

fn check_path_value(&mut self, ctx: &mut FnCtx, node: NodeId, qual: &[Name], span: Span) -> Ty {
    let module = ctx.module;
    if ctx.contract.is_some() {
        if let Some(ty) = self.maybe_contract_special_path(ctx, node, qual, span) {
            return ty;
        }
    }
    // Contract reference parameters denote their pointee in value position
    // unless an explicit `*p` is being checked.
    if ctx.contract.is_some() && qual.len() == 1 {
        if let Some(local) = self.lookup_local_ctx(ctx, &qual[0].text) {
            let lty = self.local_info(local).ty.clone();
            if let Ty::Ref { inner, .. } = lty.strip_refined() {
                let suppress = ctx.contract.as_ref().map(|c| c.suppress_deref).unwrap_or(false);
                let is_ref_param = ctx
                    .contract
                    .as_ref()
                    .map(|c| c.ref_params.contains(&local))
                    .unwrap_or(false);
                if is_ref_param && !suppress {
                    let out_ty = (**inner).clone();
                    self.set_expr_res(module, node, Resolution::ContractRefDeref(local));
                    self.set_expr_ty(module, node, out_ty.clone());
                    return out_ty;
                }
            }
        }
    }
    // Const generic parameter used as a value (e.g. array repeat count).
    if qual.len() == 1 {
        if let Some(binding) = self.generic_scope.get(&qual[0].text).cloned() {
            match binding {
                GenericBinding::Const { ty, .. } => {
                    let ty = Ty::Int(ty);
                    let _ = self.eval_const_val(module, node);
                    self.set_expr_ty(module, node, ty.clone());
                    return ty;
                }
                GenericBinding::ConcreteConst(_, ty) => {
                    let _ = self.eval_const_val(module, node);
                    let ty = Ty::Int(ty);
                    self.set_expr_ty(module, node, ty.clone());
                    return ty;
                }
                _ => {}
            }
        }
    }
    // Local variable.
    if qual.len() == 1 {
        let name = &qual[0].text;
        if let Some(local) = self.lookup_local_ctx(ctx, name) {
            self.note_capture(ctx, local);
            self.set_expr_res(module, node, Resolution::Local(local));
            let ty = self.local_info(local).ty.clone();
            if Self::is_endpoint_ty(&ty) && ctx.moved.contains(&local) {
                self.err_pub(
                    "E1004",
                    format!(
                        "use of moved value `{}` of type `{}`",
                        name,
                        self.ty_str(&ty)
                    ),
                    span,
                );
            }
            self.set_expr_ty(module, node, ty.clone());
            return ty;
        }
    }
    // Enum variant with `Enum::Variant` path syntax.
    if qual.len() >= 2 {
        let vname = &qual[qual.len() - 1];
        if let Some(def) = self.visible_def(module, &qual[..qual.len() - 1]) {
            if let DefKind::Enum(info) = self.def_clone(def).kind {
                if let Some(vi) = info.variants.iter().position(|v| v.name == vname.text) {
                    if !matches!(info.variants[vi].kind, VariantKindInfo::Unit) {
                        self.err_pub(
                            "E1004",
                            format!(
                                "enum variant `{}.{}` requires a payload",
                                info.name, vname.text
                            ),
                            span,
                        );
                    }
                    self.set_expr_res(module, node, Resolution::EnumVariant { def, variant: vi as u32 });
                    let ty = Ty::Enum { def, var_mode: false, args: Vec::new() };
                    self.set_expr_ty(module, node, ty.clone());
                    return ty;
                }
                self.err_pub(
                    "E1004",
                    format!("enum `{}` has no variant `{}`", info.name, vname.text),
                    span,
                );
                return Ty::Error;
            }
        }
    }
    let res = self.resolve_path_expr(Some(ctx), module, qual, span, Some(node));
    match res {
        Resolution::Local(_) => {
            let ty = self.expr_ty(module, node);
            ty
        }
        Resolution::Def(def) => {
            let d = self.def_clone(def);
            match d.kind {
                DefKind::Global(g) => {
                    let g_for_const = if g.kind == BindingKind::Const { g.init } else { None };
                    let ty = g.ty.clone().unwrap_or(Ty::Error);
                    if let Some(init) = g_for_const {
                        if matches!(ty.strip_refined(), Ty::Bool) {
                            if let Ok(FragAnalysis { atom: Some(FragAtom::Bool(b)), .. }) =
                                self.frag_analyze_const(d.module, init, Some(&ty))
                            {
                                self.module_infos[module].node_consts[node.0 as usize] = Some(ConstVal::Lit(b as i128));
                            }
                        }
                        if matches!(ty.strip_refined(), Ty::Int(_)) {
                            let def_module = d.module;
                            let cv = self
                                .eval_const_val_expected(def_module, init, &ty)
                                .map(|(cv, _)| cv)
                                .or_else(|| self.eval_const_val(def_module, init));
                            if let Some(cv) = cv {
                                if (node.0 as usize) < self.module_infos[module].node_consts.len() {
                                    self.module_infos[module].node_consts[node.0 as usize] = Some(cv);
                                }
                            }
                        }
                    }
                    self.set_expr_ty(module, node, ty.clone());
                    ty
                }
                DefKind::Fn(f) => {
                    let params = f.params.iter().map(|p| p.ty.clone()).collect();
                    let ty = Ty::Fn { params, ret: Box::new(f.ret.clone()) };
                    self.set_expr_ty(module, node, ty.clone());
                    ty
                }
                DefKind::Enum(info) => {
                    self.err_pub(
                        "E1004",
                        format!("enum `{}` must be qualified by a variant name", info.name),
                        span,
                    );
                    Ty::Error
                }
                DefKind::Struct(info) => {
                    self.err_pub(
                        "E1004",
                        format!("struct `{}` cannot be used as a value; use a struct literal", info.name),
                        span,
                    );
                    Ty::Error
                }
                DefKind::Alias(_) | DefKind::Pending => Ty::Error,
            }
        }
        Resolution::Builtin(b) => {
            let u8_dyn = Ty::ArraySeq {
                elem: Box::new(Ty::Int(IntTy::U8)),
                kind: SeqKindTy::Grow,
            };
            let ty = match b {
                BuiltinKind::Str => Ty::Fn {
                    params: vec![Ty::Slice { is_const: true, inner: Box::new(Ty::Int(IntTy::U8)) }],
                    ret: Box::new(u8_dyn),
                },
                BuiltinKind::Abort | BuiltinKind::Exit => {
                    Ty::Fn { params: Vec::new(), ret: Box::new(Ty::Never) }
                }
                BuiltinKind::Some => Ty::Error,
                BuiltinKind::Ok | BuiltinKind::Err => Ty::Error,
                _ => Ty::Error,
            };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        Resolution::EnumVariant { def, .. } => {
            let ty = Ty::Enum { def, var_mode: false, args: Vec::new() };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        Resolution::Module(_) | Resolution::None => Ty::Error,
        Resolution::ContractRefDeref(local) => {
            let ty = match self.local_info(local).ty.clone().strip_refined() {
                Ty::Ref { inner, .. } => (**inner).clone(),
                _ => Ty::Error,
            };
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        Resolution::ResultValue | Resolution::ErrValue => self.expr_ty(module, node),
        Resolution::Old => Ty::Error,
    }
}

fn check_struct_lit(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    qual: &[Name],
    gargs: &[NodeId],
    fields: &[NodeId],
    rest: bool,
    expected: &Option<Ty>,
    span: Span,
) -> Ty {
    let module = ctx.module;
    // Enum struct-variant literal: `Enum.Variant { ... }` parsed as qual
    // `[Enum, Variant]` (or path resolution by module).
    let mut enum_ctor: Option<(DefId, usize, String)> = None;
    let mut struct_def: Option<(DefId, String)> = None;
    if qual.len() >= 2 {
        let vname = &qual[qual.len() - 1].text;
        let def = self.visible_def(module, &qual[..qual.len() - 1]);
        if let Some(def) = def {
            if let DefKind::Enum(info) = self.def_clone(def).kind {
                if let Some(vi) = info.variants.iter().position(|v| v.name == *vname) {
                    match &info.variants[vi].kind {
                        VariantKindInfo::Struct(_) => {
                            enum_ctor = Some((def, vi, info.name.clone()));
                        }
                        _ => {
                            self.err_pub(
                                "E1004",
                                format!(
                                    "enum variant `{}.{}` has no named fields",
                                    info.name, vname
                                ),
                                span,
                            );
                            return Ty::Error;
                        }
                    }
                } else {
                    self.err_pub(
                        "E1004",
                        format!("enum `{}` has no variant `{}`", info.name, vname),
                        span,
                    );
                    return Ty::Error;
                }
            }
        }
    }
    if enum_ctor.is_none() {
        let ty = self.resolve_type_name(module, qual, span);
        match ty {
            Some(def) => match self.def_clone(def).kind {
                DefKind::Struct(info) => struct_def = Some((def, info.name.clone())),
                DefKind::Enum(info) => {
                    self.err_pub(
                        "E1004",
                        format!("enum `{}` requires a variant in a struct literal", info.name),
                        span,
                    );
                    return Ty::Error;
                }
                _ => {
                    self.err_pub("E1004", format!("`{}` is not a struct type", qual.last().map(|n| n.text.as_str()).unwrap_or("")), span);
                    return Ty::Error;
                }
            },
            None => return Ty::Error,
        }
    }
    let (def_id, variant_idx, name_for_msg) = if let Some((d, vi, n)) = &enum_ctor {
        (*d, Some(*vi), n.clone())
    } else {
        let (d, n) = struct_def.unwrap();
        (d, None, n)
    };
    let def = self.def_clone(def_id);
    let gens = def.generics.clone();
    let mut bindings: Vec<Option<GenericArg>> = vec![None; gens.len()];
    if !gargs.is_empty() {
        if gens.is_empty() {
            self.err_pub(
                "E1006",
                format!("`{}` does not take generic arguments", name_for_msg),
                span,
            );
        } else if gargs.len() != gens.len() {
            self.err_pub(
                "E1006",
                format!(
                    "`{}` expects {} generic argument(s), found {}",
                    name_for_msg,
                    gens.len(),
                    gargs.len()
                ),
                span,
            );
        } else {
            let resolved = self.resolve_generic_args(module, &gens, gargs, span);
            for (i, a) in resolved.into_iter().enumerate() {
                bindings[i] = Some(a);
            }
        }
    }
    if gens.len() > bindings.len() {
        bindings.resize(gens.len(), None);
    }
    // Expected type can supply omitted generic args.
    if bindings.iter().all(|b| b.is_none()) && !gens.is_empty() {
        if let Some(exp) = expected.as_ref().map(|t| t.strip_refined().clone()) {
            match (&exp, variant_idx) {
                (Ty::Struct { def: ed, args }, None) if *ed == def_id => {
                    for (i, a) in args.iter().enumerate() {
                        if i < bindings.len() {
                            bindings[i] = Some(a.clone());
                        }
                    }
                }
                (Ty::Enum { def: ed, args, .. }, Some(_)) if *ed == def_id => {
                    for (i, a) in args.iter().enumerate() {
                        if i < bindings.len() {
                            bindings[i] = Some(a.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let template_fields: Vec<FieldInfo> = match &def.kind {
        DefKind::Struct(info) => {
            if def.module != module && info.fields.iter().any(|field| !field.is_pub) {
                self.err_pub("E1003", format!("cannot construct `{}` outside its module because it has private fields", info.name), span);
            }
            info.fields.clone()
        }
        DefKind::Enum(info) => {
            if let Some(vi) = variant_idx {
                match &info.variants[vi].kind {
                    VariantKindInfo::Struct(fs) => fs.clone(),
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    };

    // Gather field initializers first.
    struct InitInfo {
        fname: String,
        value: NodeId,
        span: Span,
    }
    let mut inits: Vec<InitInfo> = Vec::new();
    for &fid in fields {
        let f = match Some(self.loaded.modules[module].ast.kind(fid).clone()) {
            Some(NodeKind::FieldInit(f)) => f,
            _ => continue,
        };
        let (fname, value_node) = match &f.name {
            Some(n) => (n.text.clone(), f.value),
            None => {
                let v = Some(self.loaded.modules[module].ast.expr(f.value).clone());
                match v {
                    Some(ExprKind::Path { qual, .. }) if qual.len() == 1 => {
                        (qual[0].text.clone(), f.value)
                    }
                    _ => {
                        self.err_pub(
                            "E1004",
                            "shorthand field initializer must be an identifier; write `field: value`",
                            f.span,
                        );
                        continue;
                    }
                }
            }
        };
        inits.push(InitInfo { fname, value: value_node, span: f.span });
    }

    let mut checked_vals: Vec<(String, NodeId, Ty)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for init in &inits {
        if seen.contains(&init.fname) {
            self.err_pub(
                "E1002",
                format!("field `{}` specified more than once in `{}` literal", init.fname, name_for_msg),
                init.span,
            );
        }
        seen.push(init.fname.clone());
        let Some(tmpl) = template_fields.iter().find(|x| x.name == init.fname) else {
            let avail = template_fields.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ");
            self.err_pub(
                "E1004",
                format!("unknown field `{}` in `{}` (fields: {})", init.fname, name_for_msg, avail),
                init.span,
            );
            let _ = self.check_expr(ctx, init.value, None);
            continue;
        };
        let current_args = self.bindings_to_args(def_id, &bindings);
        let partial = subst_ty(&tmpl.ty, def_id, &current_args);
        let exp_opt = if self.ty_has_unresolved_own(&partial, def_id) {
            None
        } else {
            Some(partial)
        };
        let vt = self.check_expr(ctx, init.value, exp_opt);
        let vt = self.finalize_pub(module, init.value, &vt);
        self.reject_escaping_callable(
            module,
            init.value,
            &vt,
            &format!("field `{}`", init.fname),
        );
        if !gens.is_empty() {
            self.unify_generic_param(def_id, &tmpl.ty, &vt, &mut bindings);
        }
        checked_vals.push((init.fname.clone(), init.value, vt));
    }

    if !gens.is_empty() && bindings.iter().any(|b| b.is_none()) {
        let missing: Vec<String> = gens
            .iter()
            .enumerate()
            .filter(|(i, _)| bindings[*i].is_none())
            .map(|(_, g)| g.name.clone())
            .collect();
        self.err_pub(
            "E1006",
            format!(
                "cannot infer generic argument(s) `{}` for `{}`; supply them explicitly",
                missing.join("`, `"),
                name_for_msg
            ),
            span,
        );
        return Ty::Error;
    }
    let final_args = if gens.is_empty() {
        Vec::new()
    } else {
        self.bindings_to_args(def_id, &bindings)
    };
    let field_infos = self.fields_with_args_inst(&template_fields, def_id, &final_args);
    for (fname, value_node, vt) in &checked_vals {
        let Some(finfo) = field_infos.iter().find(|x| x.name == *fname) else { continue };
        self.check_implicit_copy(module, *value_node, &finfo.ty);
        if !self.coerce_pub(ctx, *value_node, vt, &finfo.ty) {
            let sp = self.span_of(module, *value_node);
            self.mismatch(sp, &finfo.ty, vt);
        }
    }
    if !rest {
        for finfo in &field_infos {
            if !seen.contains(&finfo.name) && finfo.default.is_none() {
                self.err_pub(
                    "E1004",
                    format!("missing field `{}` in `{}` literal", finfo.name, name_for_msg),
                    span,
                );
            }
        }
    }
    let ty = if let Some((def, vi, _)) = enum_ctor {
        self.set_expr_res(module, node, Resolution::EnumVariant { def, variant: vi as u32 });
        Ty::Enum { def, var_mode: false, args: final_args }
    } else {
        self.set_expr_res(module, node, Resolution::Def(def_id));
        Ty::Struct { def: def_id, args: final_args }
    };
    self.set_expr_ty(module, node, ty.clone());
    ty
}

fn module_scope_simple(&self, module: usize, name: &str) -> Option<DefId> {
    if let Some(&id) = self.module_scopes[module].own.get(name) {
        return Some(id);
    }
    if let Some(ScopeItem::Def(id)) = self.module_scopes[module].imported_items.get(name) {
        return Some(*id);
    }
    None
}

fn check_field(&mut self, ctx: &mut FnCtx, node: NodeId, base: NodeId, name: &Name, expected: &Option<Ty>, span: Span) -> Ty {
    let module = ctx.module;
    // Enum unit variant as `Enum.Variant` or `Enum.[T].Variant`.
    let field_base_ast = self.loaded.modules[module].ast.expr(base).clone();
    let mut enum_field_path: Option<(NodeId, Vec<NodeId>)> = None;
    match &field_base_ast {
        ExprKind::Path { .. } => enum_field_path = Some((base, Vec::new())),
        ExprKind::TypeApply { base: inner, args } => {
            if let ExprKind::Path { .. } = self.loaded.modules[module].ast.expr(*inner) {
                enum_field_path = Some((*inner, args.clone()));
            }
        }
        _ => {}
    }
    if let Some((bp, targs)) = enum_field_path {
        let qual = match self.loaded.modules[module].ast.expr(bp) {
            ExprKind::Path { qual, .. } => qual.clone(),
            _ => Vec::new(),
        };
        if !qual.is_empty() {
            if let Some(def) = self.visible_def(module, &qual) {
                if let DefKind::Enum(info) = self.def_clone(def).kind {
                    if let Some(vi) = info.variants.iter().position(|v| v.name == name.text) {
                        if !matches!(info.variants[vi].kind, VariantKindInfo::Unit) {
                            self.err_pub(
                                "E1004",
                                format!(
                                    "enum variant `{}.{}` requires a payload",
                                    info.name, name.text
                                ),
                                span,
                            );
                        }
                        let gens = self.defs[def.0 as usize].generics.clone();
                        let resolved_args = if !targs.is_empty() && targs.len() == gens.len() {
                            self.resolve_generic_args(module, &gens, &targs, span)
                        } else if gens.is_empty() {
                            Vec::new()
                        } else if let Some(Ty::Enum { def: ed, args: eargs, .. }) =
                            expected.as_ref().map(|t| t.strip_refined().clone())
                        {
                            if ed == def && eargs.len() == gens.len() {
                                eargs
                            } else {
                                self.err_pub(
                                    "E1006",
                                    format!(
                                        "cannot infer generic arguments for enum `{}`; write `{}.[...].{}`",
                                        info.name, info.name, name.text
                                    ),
                                    span,
                                );
                                Vec::new()
                            }
                        } else {
                            self.err_pub(
                                "E1006",
                                format!(
                                    "cannot infer generic arguments for enum `{}`; write `{}.[...].{}`",
                                    info.name, info.name, name.text
                                ),
                                span,
                            );
                            Vec::new()
                        };
                        self.set_expr_res(module, base, Resolution::Def(def));
                        self.set_expr_res(
                            module,
                            node,
                            Resolution::EnumVariant { def, variant: vi as u32 },
                        );
                        let ty = Ty::Enum { def, var_mode: false, args: resolved_args };
                        self.set_expr_ty(module, node, ty.clone());
                        return ty;
                    }
                    self.err_pub(
                        "E1004",
                        format!("enum `{}` has no variant `{}`", info.name, name.text),
                        span,
                    );
                    return Ty::Error;
                }
            }
        }
    }
    let bt = self.check_expr(ctx, base, None);
    let bt = self.finalize_pub(module, base, &bt);
    let bt = bt.deref_for_access().clone();
    let ty = match bt.strip_refined() {
        Ty::Struct { def, args } => {
            let info = match self.def_clone(*def).kind {
                DefKind::Struct(s) => s,
                _ => {
                    return Ty::Error;
                }
            };
            let fields = self.fields_with_args_inst(&info.fields, *def, args);
            match fields.iter().find(|f| f.name == name.text) {
                Some(f) if !f.is_pub && self.defs[def.0 as usize].module != module => {
                    self.err_pub("E1003", format!("field `{}.{}` is private", info.name, name.text), name.span);
                    Ty::Error
                }
                Some(f) => f.ty.clone(),
                None => {
                    let avail = info.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ");
                    self.err_pub(
                        "E1004",
                        format!(
                            "struct `{}` has no field `{}` (fields: {})",
                            info.name, name.text, avail
                        ),
                        span,
                    );
                    Ty::Error
                }
            }
        }
        Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. } => {
            if name.text == "len" {
                Ty::Int(IntTy::I64)
            } else {
                self.err_pub(
                    "E1004",
                    format!(
                        "arrays and slices have no field `{}`; available property is `len`",
                        name.text
                    ),
                    span,
                );
                Ty::Error
            }
        }
        Ty::Pool(_) => {
            self.err_pub(
                "E1004",
                format!("pool type `{}` has no field `{}`", self.ty_str(&bt), name.text),
                span,
            );
            Ty::Error
        }
        Ty::Queue(_) => {
            self.not_impl_pub("M14", "queue field access", span);
            Ty::Error
        }
        Ty::Error => Ty::Error,
        other => {
            self.err_pub(
                "E1004",
                format!("type `{}` has no field `{}`", self.ty_str(other), name.text),
                span,
            );
            Ty::Error
        }
    };
    self.set_expr_ty(module, node, ty.clone());
    ty
}

fn check_minmax_call(
    &mut self,
    ctx: &mut FnCtx,
    args: &[NodeId],
    expected: &Option<Ty>,
    span: Span,
    is_min: bool,
) -> Ty {
    let module = ctx.module;
    let name = if is_min { "min" } else { "max" };
    let hint = expected.as_ref().filter(|t| t.is_int()).cloned();
    let lit0 = self.is_literalish(module, args[0]);
    let lit1 = self.is_literalish(module, args[1]);
    let (t0, t1) = if lit0 && !lit1 {
        let t1 = self.check_expr(ctx, args[1], hint.clone());
        let t1 = self.finalize_pub(module, args[1], &t1);
        let h = if t1.is_int() { Some(t1.clone()) } else { hint.clone() };
        let t0 = self.check_expr(ctx, args[0], h.clone());
        let t0 = self.finalize_pub(module, args[0], &t0);
        (t0, t1)
    } else if lit1 && !lit0 {
        let t0 = self.check_expr(ctx, args[0], hint.clone());
        let t0 = self.finalize_pub(module, args[0], &t0);
        let h = if t0.is_int() { Some(t0.clone()) } else { hint.clone() };
        let t1 = self.check_expr(ctx, args[1], h.clone());
        let t1 = self.finalize_pub(module, args[1], &t1);
        (t0, t1)
    } else {
        let t0 = self.check_expr(ctx, args[0], hint.clone());
        let t0 = self.finalize_pub(module, args[0], &t0);
        let h = hint.clone().or_else(|| if t0.is_int() { Some(t0.clone()) } else { None });
        let t1 = self.check_expr(ctx, args[1], h.clone());
        let t1 = self.finalize_pub(module, args[1], &t1);
        (t0, t1)
    };
    if !t0.is_int() && !t0.is_error() {
        self.err_pub(
            "E1004",
            format!("`{}` expects integer arguments, found `{}`", name, self.ty_str(&t0)),
            self.span_of(module, args[0]),
        );
    }
    if !t1.is_int() && !t1.is_error() {
        self.err_pub(
            "E1004",
            format!("`{}` expects integer arguments, found `{}`", name, self.ty_str(&t1)),
            self.span_of(module, args[1]),
        );
    }
    let a = t0.as_int();
    let b = t1.as_int();
    match (a, b) {
        (Some(x), Some(y)) => {
            if x != y {
                self.err_pub(
                    "E0302",
                    format!(
                        "cannot compare `{}` and `{}` without an explicit cast",
                        self.ty_str(&t0),
                        self.ty_str(&t1)
                    ),
                    span,
                );
                Ty::Error
            } else {
                Ty::Int(x)
            }
        }
        _ => {
            let _ = span;
            Ty::Error
        }
    }
}

fn check_call(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    callee: NodeId,
    args: &[NodeId],
    expected: &Option<Ty>,
    span: Span,
) -> Ty {
    let module = ctx.module;
    let callee_kind = Some(self.loaded.modules[module].ast.expr(callee).clone());
    // Contract `old(...)` snapshot operator.
    if let Some(ExprKind::Path { qual, args: targs }) = callee_kind.clone() {
        if targs.is_empty() && qual.len() == 1 && qual[0].text == "old" && ctx.contract.is_some() {
            let ty = self.check_old_call(ctx, node, callee, args, span);
            self.set_expr_ty(module, node, ty.clone());
            return ty;
        }
        // `min(a, b)` / `max(a, b)` type-level/contract integer intrinsics
        // (author decision 8).
        if targs.is_empty()
            && qual.len() == 1
            && matches!(qual[0].text.as_str(), "min" | "max")
            && args.len() == 2
            && self.lookup_local_ctx(ctx, &qual[0].text).is_none()
            && self.module_scope_simple(module, &qual[0].text).is_none()
        {
            let is_min = qual[0].text == "min";
            let ty = self.check_minmax_call(ctx, args, expected, span, is_min);
            self.set_expr_ty(module, node, ty.clone());
            return ty;
        }
        // `len(a)` length operator (§12.5.1).
        if targs.is_empty()
            && qual.len() == 1
            && qual[0].text == "len"
            && args.len() == 1
            && self.lookup_local_ctx(ctx, "len").is_none()
            && self.module_scope_simple(module, "len").is_none()
        {
            let at = self.check_expr(ctx, args[0], None);
            let at = self.finalize_pub(module, args[0], &at);
            let is_arr = matches!(
                at.deref_for_access().strip_refined(),
                Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. }
            );
            if !is_arr && !at.is_error() {
                self.err_pub(
                    "E1004",
                    format!("`len` expects an array or slice, found `{}`", self.ty_str(&at)),
                    span,
                );
            }
            self.set_expr_res(module, callee, Resolution::None);
            let ty = Ty::Int(IntTy::I64);
            self.set_expr_ty(module, node, ty.clone());
            return ty;
        }
    }
    // Directly-called closure literal `(|x| ...)(args)`: synthesize a
    // one-off helper and call it directly with capture references.
    if let Some(ExprKind::Closure { params: cp, body: cb }) = callee_kind.clone() {
        let (fn_ty, info) = self.check_closure_expr(ctx, callee, &cp, cb, None, span);
        let (params, ret) = match fn_ty.strip_refined() {
            Ty::Fn { params, ret } => (params.clone(), (**ret).clone()),
            _ => (Vec::new(), Ty::Error),
        };
        if args.len() != params.len() {
            self.err_pub(
                "E1006",
                format!(
                    "closure expects {} argument{}, found {}",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            );
        }
        for (i, &a) in args.iter().enumerate() {
            if let Some(pt) = params.get(i) {
                let at = self.check_expr(ctx, a, Some(pt.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, pt) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, pt, &at);
                }
            } else {
                let _ = self.check_expr(ctx, a, None);
            }
        }
        let (helper_id, _) = self.synthesize_closure_helper(&info);
        let caps: Vec<LocalId> = info.captures.iter().map(|c| c.local).collect();
        self.set_expr_res(module, callee, Resolution::Def(helper_id));
        self.set_node_mono_info(
            module,
            node,
            MonoCallInfo {
                def: helper_id,
                drop_args: Vec::new(),
                capture_locals: caps,
                forward_capture_locals: Vec::new(),
            },
        );
        self.set_expr_ty(module, node, ret.clone());
        return ret;
    }
    // Specialized higher-order function bodies call their compile-time
    // callable parameters through a direct-call substitution.
    if let Some(ExprKind::Path { qual, args: targs }) = callee_kind.clone() {
        if targs.is_empty() && qual.len() == 1 {
            if let Some(subst) = self.lookup_callable_subst(&qual[0].text) {
                let ty = self.check_substituted_callable_call(
                    ctx, node, callee, &subst, args, span,
                );
                self.set_expr_ty(module, node, ty.clone());
                return ty;
            }
        }
    }
    // Generic free-function call: callee is `f.[...]` (TypeApply) or `f[...]`.
    let generic_call = match callee_kind.clone() {
        Some(ExprKind::Path { qual, args: targs }) => {
            if !targs.is_empty() {
                if qual.len() == 1 {
                    if let Some(def) = self.module_scope_simple(module, &qual[0].text) {
                        if matches!(self.def_clone(def).kind, DefKind::Fn(_)) {
                            Some((def, targs))
                        } else { None }
                    } else { None }
                } else { None }
            } else { None }
        }
        Some(ExprKind::TypeApply { base, args: targs }) => {
            let is_cast = matches!(
                self.loaded.modules[module].ast.expr(base),
                ExprKind::Path { qual, .. } if qual.len() == 1 && matches!(qual[0].text.as_str(), "to" | "wrap")
            );
            if is_cast {
                None
            } else if let ExprKind::Path { qual, .. } = self.loaded.modules[module].ast.expr(base).clone() {
                let mut found = None;
                if qual.len() == 1 {
                    if let Some(def) = self.module_scope_simple(module, &qual[0].text) {
                        if matches!(self.def_clone(def).kind, DefKind::Fn(_)) {
                            found = Some((def, targs.clone()));
                        }
                    }
                }
                if found.is_none() {
                    if let Resolution::Def(def) = self.resolve_path_expr(Some(ctx), module, &qual, span, None) {
                        if matches!(self.def_clone(def).kind, DefKind::Fn(_)) {
                            found = Some((def, targs.clone()));
                        }
                    }
                }
                found
            } else {
                // Cast or other type-apply handled below unless generic method.
                match self.loaded.modules[module].ast.expr(base).clone() {
                    ExprKind::Field { base: recv, .. } => {
                        let _ = recv;
                        None
                    }
                    _ => None,
                }
            }
        }
        _ => None,
    };
    if let Some((def_id, explicit)) = generic_call {
        if let DefKind::Fn(finfo) = self.def_clone(def_id).kind {
            if !self.defs[def_id.0 as usize].generics.is_empty() {
                self.check_function_call_purity(ctx, &finfo.name, finfo.purity, span);
                self.set_expr_res(module, callee, Resolution::Def(def_id));
                if let ExprKind::TypeApply { base, .. } = self.loaded.modules[module].ast.expr(callee).clone() {
                    self.set_expr_res(module, base, Resolution::Def(def_id));
                }
                let ty = self.check_generic_function_call(
                    ctx, node, callee, def_id, &explicit, args, expected, span,
                );
                self.set_expr_ty(module, node, ty.clone());
                return ty;
            }
        }
    }
    let ty = match callee_kind {
        Some(ExprKind::Path { qual, args: targs }) => {
            if !targs.is_empty() {
                self.not_impl_pub("M10", "generic function calls", span);
            }
            // Builtin constructors and global prelude functions.
            let mut res: Option<Resolution> = None;
            if qual.len() == 1 {
                if let Some(local) = self.lookup_local_ctx(ctx, &qual[0].text) {
                    self.set_expr_res(module, callee, Resolution::Local(local));
                    res = Some(Resolution::Local(local));
                }
            }
            if res.is_none() {
                if qual.len() == 1 {
                    if let Some(id) = self.module_scope_simple(module, &qual[0].text) {
                        self.set_expr_res(module, callee, Resolution::Def(id));
                        res = Some(Resolution::Def(id));
                    }
                }
            }
            if res.is_none() {
                if let Some(b) = self.builtin_value(qual.last().map(|n| n.text.as_str()).unwrap_or("")) {
                    if qual.len() == 1 {
                        self.set_expr_res(module, callee, Resolution::Builtin(b));
                        res = Some(Resolution::Builtin(b));
                    }
                }
            }
            if res.is_none() {
                let r = self.resolve_path_expr(Some(ctx), module, &qual, span, Some(callee));
                res = Some(r);
            }
            match res.unwrap_or(Resolution::None) {
                Resolution::Def(def) => match self.def_clone(def).kind {
                    DefKind::Fn(f) => {
                        self.check_function_call_purity(ctx, &f.name, f.purity, span);
                        if !self.defs[def.0 as usize].generics.is_empty() {
                            let ty = self.check_generic_function_call(
                                ctx, node, callee, def, &[], args, expected, span,
                            );
                            self.set_expr_ty(module, node, ty.clone());
                            return ty;
                        }
                        if args.len() != f.params.len() {
                            self.err_pub(
                                "E1006",
                                format!(
                                    "function `{}` expects {} argument{}, found {}",
                                    f.name,
                                    f.params.len(),
                                    if f.params.len() == 1 { "" } else { "s" },
                                    args.len()
                                ),
                                span,
                            );
                        }
                        for (i, &a) in args.iter().enumerate() {
                            if let Some(p) = f.params.get(i) {
                                let saved = ctx.borrow_argument.replace((a, f.name.clone()));
                                let at = self.check_expr(ctx, a, Some(p.ty.clone()));
                                ctx.borrow_argument = saved;
                                let at = self.finalize_pub(module, a, &at);
                                self.reject_escaping_callable(
                                    module,
                                    a,
                                    &at,
                                    &format!("argument to `{}`", f.name),
                                );
                                if !matches!(p.ty.strip_refined(), Ty::Ref { .. } | Ty::Slice { .. }) {
                                    self.check_implicit_copy(module, a, &p.ty);
                                }
                                if !self.coerce_pub(ctx, a, &at, &p.ty) {
                                    let sp = self.span_of(module, a);
                                    self.mismatch(sp, &p.ty, &at);
                                }
                                if Self::is_endpoint_ty(&p.ty) {
                                    self.mark_moved_node(ctx, a);
                                }
                            } else {
                                let _ = self.check_expr(ctx, a, None);
                            }
                        }
                        f.ret
                    }
                    DefKind::Struct(info) => {
                        self.err_pub(
                            "E1004",
                            format!("struct `{}` cannot be called as a function; use a struct literal", info.name),
                            span,
                        );
                        Ty::Error
                    }
                    DefKind::Enum(info) => {
                        self.err_pub(
                            "E1004",
                            format!("enum `{}` cannot be called as a function", info.name),
                            span,
                        );
                        Ty::Error
                    }
                    DefKind::Global(_) => {
                        self.err_pub("E1004", "global variable is not callable", span);
                        Ty::Error
                    }
                    DefKind::Alias(_) | DefKind::Pending => Ty::Error,
                },
                Resolution::Builtin(b) => self.check_builtin_call(ctx, node, b, args, expected, span),
                Resolution::Local(lid) => {
                    let lty = self.local_info(lid).ty.clone();
                    match lty.strip_refined() {
                        Ty::Fn { params, ret } => {
                            let params = params.clone();
                            let ret = (**ret).clone();
                            if ctx.contract.is_some() || ctx.in_assert || ctx.purity == Purity::Pure {
                                self.check_function_call_purity(ctx, "callable", Purity::Ordinary, span);
                            }
                            if args.len() != params.len() {
                                self.err_pub(
                                    "E1006",
                                    format!(
                                        "callable expects {} argument{}, found {}",
                                        params.len(),
                                        if params.len() == 1 { "" } else { "s" },
                                        args.len()
                                    ),
                                    span,
                                );
                            }
                            for (i, &a) in args.iter().enumerate() {
                                if let Some(pt) = params.get(i) {
                                    let at = self.check_expr(ctx, a, Some(pt.clone()));
                                    let at = self.finalize_pub(module, a, &at);
                                    if !self.coerce_pub(ctx, a, &at, pt) {
                                        let sp = self.span_of(module, a);
                                        self.mismatch(sp, pt, &at);
                                    }
                                } else {
                                    let _ = self.check_expr(ctx, a, None);
                                }
                            }
                            ret
                        }
                        Ty::TypeParam { .. } => {
                            if let Some(Ty::Fn { params, ret }) = fn_bound_of_ty(&self.defs, &lty) {
                                if ctx.contract.is_some() || ctx.in_assert {
                                    self.check_function_call_purity(ctx, "callable", Purity::Ordinary, span);
                                }
                                if args.len() != params.len() {
                                    self.err_pub(
                                        "E1006",
                                        format!(
                                            "callable expects {} argument{}, found {}",
                                            params.len(),
                                            if params.len() == 1 { "" } else { "s" },
                                            args.len()
                                        ),
                                        span,
                                    );
                                }
                                for (i, &a) in args.iter().enumerate() {
                                    if let Some(pt) = params.get(i) {
                                        let at = self.check_expr(ctx, a, Some(pt.clone()));
                                        let at = self.finalize_pub(module, a, &at);
                                        if !self.coerce_pub(ctx, a, &at, pt) {
                                            let sp = self.span_of(module, a);
                                            self.mismatch(sp, pt, &at);
                                        }
                                    } else {
                                        let _ = self.check_expr(ctx, a, None);
                                    }
                                }
                                *ret.clone()
                            } else {
                                self.err_pub(
                                    "E1004",
                                    format!("value of type `{}` is not callable", self.ty_str(&lty)),
                                    span,
                                );
                                Ty::Error
                            }
                        }
                        _ => {
                            self.err_pub(
                                "E1004",
                                format!("value of type `{}` is not callable", self.ty_str(&lty)),
                                span,
                            );
                            Ty::Error
                        }
                    }
                }
                Resolution::EnumVariant { .. } => Ty::Error,
                Resolution::ResultValue | Resolution::ErrValue | Resolution::Old | Resolution::ContractRefDeref(_) => Ty::Error,
                Resolution::Module(_) | Resolution::None => {
                    self.err_pub(
                        "E1004",
                        format!(
                            "cannot call `{}`",
                            qual.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("::")
                        ),
                        span,
                    );
                    Ty::Error
                }
            }
        }
        Some(ExprKind::Field { base, name }) => {
            // Queue/Sender/Receiver type-applied constructors:
            // `Queue.[T].new()`, `Queue.[T].bounded(cap)`, etc.
            let ctor_base = self.loaded.modules[module].ast.expr(base).clone();
            if let ExprKind::TypeApply { base: inner, args: targs } = ctor_base {
                let inner_kind = self.loaded.modules[module].ast.expr(inner).clone();
                if let ExprKind::Path { qual, .. } = inner_kind {
                    if qual.len() == 1 && matches!(qual[0].text.as_str(), "Queue" | "Sender" | "Receiver") {
                        let ctor = qual[0].text.clone();
                        let inner_ty = if let Some(&targ) = targs.first() {
                            match self.loaded.modules[module].ast.kind(targ).clone() {
                                NodeKind::TypeArg(levy_ast::TypeArgKind::Type(t)) => self.resolve_type_pub(module, t),
                                _ => {
                                    self.err_pub("E1006", format!("`{}` expects a type argument", ctor), span);
                                    Ty::Error
                                }
                            }
                        } else {
                            self.err_pub("E1004", format!("`{}` requires a type argument", ctor), span);
                            Ty::Error
                        };
                        let qty = match ctor.as_str() {
                            "Queue" => Ty::Queue(Box::new(inner_ty.clone())),
                            "Sender" => Ty::Sender(Box::new(inner_ty.clone())),
                            _ => Ty::Receiver(Box::new(inner_ty.clone())),
                        };
                        self.validate_queue_cycles(&qty, span);
                        let m = name.text.as_str();
                        match (ctor.as_str(), m) {
                            ("Queue", "new") | ("Sender", "new") => {
                                if !args.is_empty() {
                                    self.err_pub("E1006", format!("`{}` expects no arguments", m), span);
                                }
                                let ty = if ctor == "Queue" {
                                    qty
                                } else {
                                    Ty::Tuple(vec![
                                        Ty::Sender(Box::new(inner_ty.clone())),
                                        Ty::Receiver(Box::new(inner_ty.clone())),
                                    ])
                                };
                                self.set_expr_ty(module, node, ty.clone());
                                return ty;
                            }
                            ("Queue", "bounded") | ("Sender", "bounded") => {
                                if args.len() != 1 {
                                    self.err_pub("E1006", format!("`{}` expects 1 argument", m), span);
                                }
                                if let Some(&a) = args.first() {
                                    let t = self.check_expr(ctx, a, Some(Ty::Int(IntTy::I64)));
                                    let _ = t;
                                }
                                let ty = if ctor == "Queue" {
                                    qty
                                } else {
                                    Ty::Tuple(vec![
                                        Ty::Sender(Box::new(inner_ty.clone())),
                                        Ty::Receiver(Box::new(inner_ty.clone())),
                                    ])
                                };
                                self.set_expr_ty(module, node, ty.clone());
                                return ty;
                            }
                            _ => {
                                self.err_pub(
                                    "E1004",
                                    format!("no constructor method `{}` on `{}`", m, ctor),
                                    span,
                                );
                                self.set_expr_ty(module, node, Ty::Error);
                                return Ty::Error;
                            }
                        }
                    }
                }
            }
            // Enum tuple-variant constructor `Enum.Variant(args...)` or
            // `Enum.[T].Variant(args...)`.
            let ast = &self.loaded.modules[module].ast;
            let base_expr = ast.expr(base).clone();
            let mut base_path_node: Option<NodeId> = None;
            let mut targs: Vec<NodeId> = Vec::new();
            match &base_expr {
                ExprKind::Path { .. } => base_path_node = Some(base),
                ExprKind::TypeApply { base: inner, args } => {
                    if let ExprKind::Path { .. } = ast.expr(*inner) {
                        base_path_node = Some(*inner);
                        targs = args.clone();
                    }
                }
                _ => {}
            }
            let mut enum_variant: Option<(DefId, u32, VariantInfo, String, Vec<GenericArg>)> = None;
            if let Some(bp) = base_path_node {
                let qual = match ast.expr(bp) {
                    ExprKind::Path { qual, .. } => qual.clone(),
                    _ => Vec::new(),
                };
                if let Some(def) = self.visible_def(module, &qual) {
                    if let DefKind::Enum(info) = self.def_clone(def).kind {
                        let gens = self.defs[def.0 as usize].generics.clone();
                        let mut gbindings = vec![None; gens.len()];
                        if !targs.is_empty() {
                            if gens.is_empty() {
                                self.err_pub(
                                    "E1006",
                                    format!("enum `{}` does not take generic arguments", info.name),
                                    span,
                                );
                            } else if targs.len() != gens.len() {
                                self.err_pub(
                                    "E1006",
                                    format!(
                                        "enum `{}` expects {} generic argument(s), found {}",
                                        info.name,
                                        gens.len(),
                                        targs.len()
                                    ),
                                    span,
                                );
                            } else {
                                for (i, a) in self
                                    .resolve_generic_args(module, &gens, &targs, span)
                                    .into_iter()
                                    .enumerate()
                                {
                                    if i < gbindings.len() {
                                        gbindings[i] = Some(a);
                                    }
                                }
                            }
                        } else if !gens.is_empty() {
                            if let Some(Ty::Enum { def: ed, args: eargs, .. }) =
                                expected.as_ref().map(|t| t.strip_refined().clone())
                            {
                                if ed == def {
                                    for (i, a) in eargs.into_iter().enumerate() {
                                        if i < gbindings.len() {
                                            gbindings[i] = Some(a);
                                        }
                                    }
                                }
                            }
                        }
                        let resolved_args: Vec<GenericArg> = gbindings
                            .iter()
                            .enumerate()
                            .map(|(i, b)| {
                                b.clone().unwrap_or_else(|| {
                                    let g = &gens[i];
                                    match &g.kind {
                                        GenericParamKindInfo::Type { .. } => {
                                            GenericArg::Type(Ty::TypeParam {
                                                owner: def,
                                                index: i as u32,
                                                name: g.name.clone(),
                                            })
                                        }
                                        GenericParamKindInfo::Const { ty } => GenericArg::Const(
                                            ConstVal::param_typed(
                                                def,
                                                i as u32,
                                                g.name.clone(),
                                                ty.strip_refined().as_int().unwrap_or(IntTy::Usize),
                                            ),
                                        ),
                                    }
                                })
                            })
                            .collect();
                        if let Some(vi) = info.variants.iter().position(|v| v.name == name.text) {
                            let subst_variants =
                                self.variants_with_args_inst(&info.variants, def, &resolved_args);
                            enum_variant = Some((
                                def,
                                vi as u32,
                                subst_variants[vi].clone(),
                                info.name.clone(),
                                resolved_args,
                            ));
                        } else {
                            self.err_pub(
                                "E1004",
                                format!("enum `{}` has no variant `{}`", info.name, name.text),
                                span,
                            );
                            return Ty::Error;
                        }
                    }
                }
            }
            if let Some((def, vi, variant, ename, vargs)) = enum_variant {
                match &variant.kind {
                    VariantKindInfo::Tuple(tys) => {
                        if args.len() != tys.len() {
                            self.err_pub(
                                "E1006",
                                format!(
                                    "enum variant `{}.{}` expects {} argument(s), found {}",
                                    ename,
                                    variant.name,
                                    tys.len(),
                                    args.len()
                                ),
                                span,
                            );
                        }
                        for (i, &a) in args.iter().enumerate() {
                            if let Some(pt) = tys.get(i) {
                                let at = self.check_expr(ctx, a, Some(pt.clone()));
                                let at = self.finalize_pub(module, a, &at);
                                self.check_implicit_copy(module, a, pt);
                                if !self.coerce_pub(ctx, a, &at, pt) {
                                    let sp = self.span_of(module, a);
                                    self.mismatch(sp, pt, &at);
                                }
                            } else {
                                let _ = self.check_expr(ctx, a, None);
                            }
                        }
                        self.set_expr_res(module, base, Resolution::Def(def));
                        self.set_expr_res(
                            module,
                            callee,
                            Resolution::EnumVariant { def, variant: vi },
                        );
                        let ty = Ty::Enum { def, var_mode: false, args: vargs };
                        self.set_expr_ty(module, callee, ty.clone());
                        ty
                    }
                    VariantKindInfo::Unit => {
                        self.err_pub(
                            "E1004",
                            format!("unit variant `{}.{}` takes no arguments", ename, variant.name),
                            span,
                        );
                        Ty::Error
                    }
                    VariantKindInfo::Struct(_) => {
                        self.err_pub(
                            "E1004",
                            format!(
                                "struct variant `{}.{}` must be constructed with braces",
                                ename, variant.name
                            ),
                            span,
                        );
                        Ty::Error
                    }
                }
            } else {
                // Method call.
                self.check_method_call(ctx, node, base, &name, args, span)
            }
        }
        Some(ExprKind::TypeApply { base, args: targs }) => {
            // Author casts: to[T](x) / wrap[T](x).
            let base_ast = self.loaded.modules[module].ast.expr(base).clone();
            let is_cast_builtin = match &base_ast {
                ExprKind::Path { qual, .. } if qual.len() == 1 => {
                    matches!(qual[0].text.as_str(), "to" | "wrap")
                }
                _ => false,
            };
            if is_cast_builtin {
                let name = match &base_ast { ExprKind::Path { qual, .. } => qual[0].text.clone(), _ => String::new() };
                if targs.len() != 1 {
                    self.err_pub("E1006", format!("`{}` expects one type argument", name), span);
                }
                let target = match targs.first().map(|t| self.loaded.modules[module].ast.kind(*t).clone()) {
                    Some(NodeKind::TypeArg(levy_ast::TypeArgKind::Type(t))) => self.resolve_type_pub(module, t),
                    _ => {
                        self.err_pub("E1006", format!("`{}` expects a type argument", name), span);
                        Ty::Error
                    }
                };
                if args.len() != 1 {
                    self.err_pub("E1006", format!("`{}` expects 1 value argument, found {}", name, args.len()), span);
                }
                if let Some(&a) = args.first() {
                    let at = self.check_expr(ctx, a, None);
                    let at = self.finalize_pub(module, a, &at);
                    let ok = matches!(target.strip_refined(), Ty::Int(_) | Ty::Float(_) | Ty::Bool)
                        && matches!(at.strip_refined(), Ty::Int(_) | Ty::Float(_) | Ty::Bool);
                    if !ok && !target.is_error() && !at.is_error() {
                        self.err_pub("E1006", format!("`{}` supports casts between numeric/bool primitives only", name), span);
                    }
                }
                let ty = target;
                self.set_expr_ty(module, node, ty.clone());
                return ty;
            }
            // Generic method or pool/queue constructor.
            let _ = (base, targs, args);
            let bty = self.infer_type_apply_receiver(ctx, base);
            let _ = bty;
            self.not_impl_pub("M10", "generic method calls / type-applied constructors", span);
            Ty::Error
        }
        _ => {
            let ct = self.check_expr(ctx, callee, None);
            let ct = self.finalize_pub(module, callee, &ct);
            let _ = ct;
            self.not_impl_pub("M10", "indirect function calls and closures", span);
            Ty::Error
        }
    };
    self.set_expr_ty(module, node, ty.clone());
    ty
}

fn infer_type_apply_receiver(&mut self, ctx: &mut FnCtx, base: NodeId) -> Ty {
    let module = ctx.module;
    if let ExprKind::Field { base: inner, name } =
        self.loaded.modules[module].ast.expr(base).clone()
    {
        let _ = name;
        let _ = inner;
    }
    Ty::Error
}

fn check_builtin_call(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    b: BuiltinKind,
    args: &[NodeId],
    expected: &Option<Ty>,
    span: Span,
) -> Ty {
    let module = ctx.module;
    let u8_slice = Ty::Slice { is_const: true, inner: Box::new(Ty::Int(IntTy::U8)) };
    if matches!(b, BuiltinKind::Print | BuiltinKind::Println | BuiltinKind::Eprintln | BuiltinKind::Abort | BuiltinKind::Exit | BuiltinKind::Str) {
        self.check_contract_builtin_purity(ctx, b.name(), span);
    }
    match b {
        BuiltinKind::Print | BuiltinKind::Println | BuiltinKind::Eprintln => {
            if args.len() != 1 {
                self.err_pub(
                    "E1006",
                    format!("`{}` expects 1 argument, found {}", b.name(), args.len()),
                    span,
                );
            }
            if let Some(&a) = args.first() {
                let at = self.check_expr(ctx, a, Some(u8_slice.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, &u8_slice) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &u8_slice, &at);
                }
            }
            for &a in args.iter().skip(1) {
                let _ = self.check_expr(ctx, a, None);
            }
            Ty::Unit
        }
        BuiltinKind::Str => {
            if args.is_empty() {
                self.err_pub("E1006", "`str` expects at least 1 argument", span);
            }
            for &a in args {
                let t = self.check_expr(ctx, a, None);
                let t = self.finalize_pub(module, a, &t);
                if !self.is_printable(&t) {
                    self.err_pub(
                        "E1004",
                        format!(
                            "`str` cannot format value of type `{}` (supported: integers, floats, bool, char, strings, arrays, slices, structs, enums, tuples)",
                            self.ty_str(&t)
                        ),
                        self.span_of(module, a),
                    );
                }
            }
            Ty::ArraySeq {
                elem: Box::new(Ty::Int(IntTy::U8)),
                kind: SeqKindTy::Grow,
            }
        }
        BuiltinKind::Format => {
            if args.is_empty() {
                self.err_pub("E1006", "`format` expects a destination buffer and at least 1 argument", span);
            }
            let u8_dyn = Ty::ArraySeq {
                elem: Box::new(Ty::Int(IntTy::U8)),
                kind: SeqKindTy::Grow,
            };
            let out_ty = Ty::Ref { is_const: false, inner: Box::new(u8_dyn) };
            if let Some(&a) = args.first() {
                let at = self.check_expr(ctx, a, Some(out_ty.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, &out_ty) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &out_ty, &at);
                }
            }
            for &a in args.iter().skip(1) {
                let t = self.check_expr(ctx, a, None);
                let t = self.finalize_pub(module, a, &t);
                if !self.is_printable(&t) {
                    self.err_pub(
                        "E1004",
                        format!(
                            "`format` cannot format value of type `{}` (supported: integers, floats, bool, char, strings, arrays, slices, structs, enums, tuples)",
                            self.ty_str(&t)
                        ),
                        self.span_of(module, a),
                    );
                }
            }
            Ty::Unit
        }
        BuiltinKind::IoReadFile => {
            if args.len() != 2 {
                self.err_pub("E1006", "...", span);
            }
            let u8_dyn = Ty::ArraySeq {
                elem: Box::new(Ty::Int(IntTy::U8)),
                kind: SeqKindTy::Grow,
            };
            let out_ty = Ty::Ref { is_const: false, inner: Box::new(u8_dyn) };
            if let Some(&a) = args.first() {
                let at = self.check_expr(ctx, a, Some(u8_slice.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, &u8_slice) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &u8_slice, &at);
                }
            }
            if let Some(&a) = args.get(1) {
                let at = self.check_expr(ctx, a, Some(out_ty.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, &out_ty) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &out_ty, &at);
                }
            }
            Ty::Int(IntTy::I64)
        }
        BuiltinKind::IoWriteFile | BuiltinKind::IoAppendFile => {
            if args.len() != 2 {
                self.err_pub("E1006", "...", span);
            }
            for &a in args.iter().take(2) {
                let at = self.check_expr(ctx, a, Some(u8_slice.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, &u8_slice) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &u8_slice, &at);
                }
            }
            for &a in args.iter().skip(2) {
                let _ = self.check_expr(ctx, a, None);
            }
            Ty::Int(IntTy::I64)
        }
        BuiltinKind::IoReadLine => {
            let u8_dyn = Ty::ArraySeq {
                elem: Box::new(Ty::Int(IntTy::U8)),
                kind: SeqKindTy::Grow,
            };
            let out_ty = Ty::Ref { is_const: false, inner: Box::new(u8_dyn) };
            if let Some(&a) = args.first() {
                let at = self.check_expr(ctx, a, Some(out_ty.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, &out_ty) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &out_ty, &at);
                }
            }
            for &a in args.iter().skip(1) {
                let _ = self.check_expr(ctx, a, None);
            }
            Ty::Int(IntTy::I64)
        }
        BuiltinKind::StrParseF64 => {
            let f64_out = Ty::Ref { is_const: false, inner: Box::new(Ty::Float(crate::types::FloatTy::F64)) };
            if let Some(&a) = args.first() {
                let at = self.check_expr(ctx, a, Some(u8_slice.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, &u8_slice) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &u8_slice, &at);
                }
            }
            if let Some(&a) = args.get(1) {
                let at = self.check_expr(ctx, a, Some(f64_out.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, &f64_out) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &f64_out, &at);
                }
            }
            Ty::Int(IntTy::I64)
        }
        BuiltinKind::ThreadHardwareThreads => {
            for &a in args {
                let _ = self.check_expr(ctx, a, None);
            }
            Ty::Int(IntTy::I64)
        }
        BuiltinKind::ThreadSleepMs => {
            let i64_ty = Ty::Int(IntTy::I64);
            if let Some(&a) = args.first() {
                let at = self.check_expr(ctx, a, Some(i64_ty.clone()));
                let at = self.finalize_pub(module, a, &at);
                if !self.coerce_pub(ctx, a, &at, &i64_ty) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &i64_ty, &at);
                }
            }
            for &a in args.iter().skip(1) {
                let _ = self.check_expr(ctx, a, None);
            }
            Ty::Unit
        }
        BuiltinKind::Abort => {
            for &a in args {
                let _ = self.check_expr(ctx, a, None);
            }
            Ty::Never
        }
        BuiltinKind::Exit => {
            if args.len() != 1 {
                self.err_pub("E1006", "`exit` expects 1 argument", span);
            }
            for &a in args {
                let t = self.check_expr(ctx, a, None);
                let t = self.finalize_pub(module, a, &t);
                if !t.is_int() && !t.is_error() {
                    self.err_pub(
                        "E1004",
                        format!("`exit` code must be an integer, found `{}`", self.ty_str(&t)),
                        span,
                    );
                }
            }
            Ty::Never
        }
        BuiltinKind::Some => {
            if args.len() != 1 {
                self.err_pub("E1006", "`Some` expects 1 argument", span);
            }
            let exp_inner = match expected.as_ref().map(|t| t.strip_refined()) {
                Some(Ty::Optional(inner)) => Some((**inner).clone()),
                _ => None,
            };
            let inner = if let Some(&a) = args.first() {
                let t = self.check_expr(ctx, a, exp_inner.clone());
                let t = self.finalize_pub(module, a, &t);
                if let Some(ei) = &exp_inner {
                    if !self.coerce_pub(ctx, a, &t, ei) {
                        let sp = self.span_of(module, a);
                        self.mismatch(sp, ei, &t);
                    }
                }
                t
            } else {
                Ty::Error
            };
            let ty = exp_inner
                .map(|i| Ty::Optional(Box::new(i)))
                .unwrap_or(Ty::Optional(Box::new(inner)));
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
        BuiltinKind::Ok | BuiltinKind::Err => {
            if args.len() != 1 {
                self.err_pub(
                    "E1006",
                    format!("`{}` expects 1 argument", b.name()),
                    span,
                );
            }
            let expected_union = match expected.as_ref().map(|t| t.strip_refined()) {
                Some(Ty::ErrorUnion(ok, err)) => Some(((**ok).clone(), (**err).clone())),
                _ => None,
            };
            let Some((ok_ty, err_ty)) = expected_union else {
                // Infer a union only if both sides are known; otherwise report
                // the missing context (the v1 rule is contextual error unions).
                for &a in args {
                    let _ = self.check_expr(ctx, a, None);
                }
                self.err_pub(
                    "E1004",
                    format!(
                        "cannot infer the error union for `{}`; add an explicit result type",
                        b.name()
                    ),
                    span,
                );
                return Ty::Error;
            };
            let want = if b == BuiltinKind::Ok { ok_ty.clone() } else { err_ty.clone() };
            if let Some(&a) = args.first() {
                let t = self.check_expr(ctx, a, Some(want.clone()));
                let t = self.finalize_pub(module, a, &t);
                if !self.coerce_pub(ctx, a, &t, &want) {
                    let sp = self.span_of(module, a);
                    self.mismatch(sp, &want, &t);
                }
            }
            let ty = Ty::ErrorUnion(Box::new(ok_ty), Box::new(err_ty));
            self.set_expr_ty(module, node, ty.clone());
            ty
        }
    }
}

fn is_printable(&self, t: &Ty) -> bool {
    match t.strip_refined() {
        // Generic bodies are checked again with concrete types at specialization.
        Ty::TypeParam { .. } => true,
        Ty::Int(_) | Ty::IntLit | Ty::Float(_) | Ty::Bool | Ty::Unit | Ty::Never | Ty::Error => true,
        Ty::Slice { inner, .. } => {
            matches!(inner.as_ref(), Ty::Int(IntTy::U8)) || self.is_printable(inner)
        }
        Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } => self.is_printable(elem),
        Ty::Refined(..) => true,
        Ty::Tuple(ts) => ts.iter().all(|x| self.is_printable(x)),
        Ty::Struct { def, args } => match self.defs.get(def.0 as usize).map(|d| &d.kind) {
            Some(DefKind::Struct(s)) => fields_with_args(&s.fields, *def, args).iter().all(|f| self.is_printable(&f.ty)),
            _ => false,
        },
        Ty::Enum { def, .. } => match self.defs.get(def.0 as usize).map(|d| &d.kind) {
            Some(DefKind::Enum(e)) => e.variants.iter().all(|v| match &v.kind {
                VariantKindInfo::Unit => true,
                VariantKindInfo::Tuple(ts) => ts.iter().all(|x| self.is_printable(x)),
                VariantKindInfo::Struct(fs) => fs.iter().all(|f| self.is_printable(&f.ty)),
            }),
            _ => false,
        },
        _ => false,
    }
}

fn check_method_call(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    base: NodeId,
    name: &Name,
    args: &[NodeId],
    span: Span,
) -> Ty {
    let module = ctx.module;
    let m = name.text.as_str();
    // Built-in generic constructor `Pool.[T].new()` / `Queue.[T].new()`.
    if let ExprKind::TypeApply { base: tbase, args: targs } =
        self.loaded.modules[module].ast.expr(base).clone()
    {
        if let ExprKind::Path { qual, .. } =
            self.loaded.modules[module].ast.expr(tbase).clone()
        {
            if qual.len() == 1 && qual[0].text == "Pool" {
                if m != "new" {
                    self.err_pub(
                        "E1004",
                        format!("no method `{}` on the `Pool` type constructor", m),
                        span,
                    );
                    for &a in args {
                        let _ = self.check_expr(ctx, a, None);
                    }
                    return Ty::Error;
                }
                if !args.is_empty() {
                    self.err_pub(
                        "E1006",
                        format!("`Pool.new` expects 0 arguments, found {}", args.len()),
                        span,
                    );
                    for &a in args {
                        let _ = self.check_expr(ctx, a, None);
                    }
                }
                let elem = match targs.first().copied() {
                    Some(t) => self.resolve_type_arg_type(module, t),
                    None => {
                        self.err_pub("E1006", "`Pool` requires a type argument", span);
                        Ty::Error
                    }
                };
                if targs.len() > 1 {
                    self.err_pub(
                        "E1006",
                        format!("`Pool` expects 1 type argument, found {}", targs.len()),
                        span,
                    );
                }
                let ty = Ty::Pool(Box::new(elem));
                self.pool_type_checks.push((ty.clone(), span));
                self.set_expr_ty(module, node, ty.clone());
                return ty;
            }
        }
    }
    let recv = self.check_expr(ctx, base, None);
    let recv = self.finalize_pub(module, base, &recv);
    let rbase = recv.deref_for_access().clone();
    if matches!(
        m,
        "push" | "append" | "clear" | "truncate" | "pop_n" | "reserve" | "pop"
            | "alloc" | "free" | "try_free"
    ) {
        self.check_mutation_purity(ctx, base, span, Some(m));
    }
    match &rbase {
        Ty::Array { elem, .. }
        | Ty::ArraySeq { elem, .. }
        | Ty::Slice { inner: elem, .. } => {
            let elem = (**elem).clone();
            let resizable = matches!(
                rbase.strip_refined(),
                Ty::ArraySeq { kind: crate::types::SeqKindTy::Grow, .. }
                    | Ty::ArraySeq { kind: crate::types::SeqKindTy::GrowShrink, .. }
                    | Ty::ArraySeq { kind: crate::types::SeqKindTy::Bounded(_), .. }
            );
            let mutable_receiver = matches!(
                rbase.strip_refined(),
                Ty::ArraySeq { kind: crate::types::SeqKindTy::Grow, .. }
                    | Ty::ArraySeq { kind: crate::types::SeqKindTy::GrowShrink, .. }
                    | Ty::ArraySeq { kind: crate::types::SeqKindTy::Bounded(_), .. }
            );
            match m {
                "len" => {
                    if !args.is_empty() {
                        self.err_pub("E1006", "`len` expects no arguments", span);
                    }
                    Ty::Int(IntTy::I64)
                }
                "push" | "append" => {
                    if !resizable {
                        self.err_pub(
                            "E1004",
                            format!(
                                "method `{}` is not available on frozen/fixed type `{}`",
                                m,
                                self.ty_str(&rbase)
                            ),
                            span,
                        );
                    } else if mutable_receiver {
                        self.check_receiver_assignable(ctx, base, span);
                    }
                    if m == "push" {
                        if args.len() != 1 {
                            self.err_pub("E1006", "`push` expects 1 argument", span);
                        }
                        if let Some(&a) = args.first() {
                            let at = self.check_expr(ctx, a, Some(elem.clone()));
                            let at = self.finalize_pub(module, a, &at);
                            self.check_implicit_copy(module, a, &elem);
                            if !self.coerce_pub(ctx, a, &at, &elem) {
                                let sp = self.span_of(module, a);
                                self.mismatch(sp, &elem, &at);
                            }
                        }
                    } else {
                        if args.len() != 1 {
                            self.err_pub("E1006", "`append` expects 1 argument", span);
                        }
                        let src_ty = Ty::Slice {
                            is_const: true,
                            inner: Box::new(elem.clone()),
                        };
                        if let Some(&a) = args.first() {
                            let at = self.check_expr(ctx, a, Some(src_ty.clone()));
                            let at = self.finalize_pub(module, a, &at);
                            if !self.coerce_pub(ctx, a, &at, &src_ty) {
                                let sp = self.span_of(module, a);
                                self.mismatch(sp, &src_ty, &at);
                            }
                        }
                    }
                    if m == "push" {
                        Ty::Ref { is_const: false, inner: Box::new(elem) }
                    } else {
                        Ty::Unit
                    }
                }
                "clear" => {
                    if !args.is_empty() {
                        self.err_pub("E1006", "`clear` expects no arguments", span);
                    }
                    if !resizable {
                        self.err_pub(
                            "E1004",
                            format!("method `clear` is not available on type `{}`", self.ty_str(&rbase)),
                            span,
                        );
                    } else if mutable_receiver {
                        self.check_receiver_assignable(ctx, base, span);
                    }
                    Ty::Unit
                }
                "truncate" | "pop_n" => {
                    if !resizable {
                        self.err_pub(
                            "E1004",
                            format!("method `{}` is not available on type `{}`", m, self.ty_str(&rbase)),
                            span,
                        );
                    } else if mutable_receiver {
                        self.check_receiver_assignable(ctx, base, span);
                    }
                    if args.len() != 1 {
                        self.err_pub("E1006", format!("`{}` expects 1 argument", m), span);
                    }
                    for &a in args {
                        let t = self.check_expr(ctx, a, Some(Ty::Int(IntTy::I64)));
                        let t = self.finalize_pub(module, a, &t);
                        let _ = t;
                    }
                    Ty::Unit
                }
                "reserve" => {
                    if !resizable {
                        self.err_pub(
                            "E1004",
                            format!("method `reserve` is not available on type `{}`", self.ty_str(&rbase)),
                            span,
                        );
                    } else if mutable_receiver {
                        self.check_receiver_assignable(ctx, base, span);
                    }
                    for &a in args {
                        let _ = self.check_expr(ctx, a, Some(Ty::Int(IntTy::I64)));
                    }
                    Ty::Unit
                }
                "pop" => {
                    if !resizable {
                        self.err_pub(
                            "E1004",
                            format!("method `pop` is not available on type `{}`", self.ty_str(&rbase)),
                            span,
                        );
                    } else if mutable_receiver {
                        self.check_receiver_assignable(ctx, base, span);
                    }
                    if !args.is_empty() {
                        self.err_pub("E1006", "`pop` expects no arguments", span);
                    }
                    elem
                }
                "capacity" | "is_empty" => {
                    if !args.is_empty() {
                        self.err_pub("E1006", format!("`{}` expects no arguments", m), span);
                    }
                    if m == "is_empty" {
                        Ty::Bool
                    } else {
                        Ty::Int(IntTy::I64)
                    }
                }
                "index_of" => {
                    if args.len() != 1 {
                        self.err_pub("E1006", "`index_of` expects 1 argument", span);
                    }
                    for &a in args {
                        let _ = self.check_expr(ctx, a, Some(Ty::Ref {
                            is_const: true,
                            inner: Box::new(elem.clone()),
                        }));
                    }
                    Ty::Int(IntTy::I64)
                }
                _ => {
                    if matches!(rbase, Ty::ArraySeq { .. }) {
                        self.err_pub(
                            "E1004",
                            format!("no method `{}` on array type `{}`", m, self.ty_str(&rbase)),
                            span,
                        );
                    } else {
                        self.err_pub(
                            "E1004",
                            format!("no method `{}` on array/slice type `{}`", m, self.ty_str(&rbase)),
                            span,
                        );
                    }
                    Ty::Error
                }
            }
        }
        Ty::Struct { def: info_def, .. } | Ty::Enum { def: info_def, .. } => {
            let _ = info_def;
            self.not_impl_pub("M6", &format!("method calls (`.{}`)", m), span);
            for &a in args {
                let _ = self.check_expr(ctx, a, None);
            }
            Ty::Error
        }
        Ty::Pool(inner) => {
            let elem = (**inner).clone();
            let handle_ty = Ty::Handle(Box::new(elem.clone()));
            let check_arg = |this: &mut Self,
                             ctx: &mut FnCtx,
                             want: &Ty,
                             args: &[NodeId],
                             span: Span|
             -> Ty {
                if args.len() != 1 {
                    this.err_pub("E1006", format!("`{}` expects 1 argument, found {}", m, args.len()), span);
                }
                if let Some(&a) = args.first() {
                    let at = this.check_expr(ctx, a, Some(want.clone()));
                    let at = this.finalize_pub(ctx.module, a, &at);
                    this.check_implicit_copy(ctx.module, a, want);
                    if !this.coerce_pub(ctx, a, &at, want) {
                        let sp = this.span_of(ctx.module, a);
                        this.mismatch(sp, want, &at);
                    }
                }
                Ty::Error
            };
            match m {
                "alloc" => {
                    self.check_receiver_assignable(ctx, base, span);
                    let _ = check_arg(self, ctx, &elem, args, span);
                    handle_ty
                }
                "get" => {
                    self.check_receiver_assignable(ctx, base, span);
                    let _ = check_arg(self, ctx, &handle_ty, args, span);
                    Ty::Optional(Box::new(Ty::Ref {
                        is_const: false,
                        inner: Box::new(elem),
                    }))
                }
                "get_const" => {
                    let _ = check_arg(self, ctx, &handle_ty, args, span);
                    Ty::Optional(Box::new(Ty::Ref {
                        is_const: true,
                        inner: Box::new(elem),
                    }))
                }
                "valid" => {
                    let _ = check_arg(self, ctx, &handle_ty, args, span);
                    Ty::Bool
                }
                "free" => {
                    self.check_receiver_assignable(ctx, base, span);
                    let _ = check_arg(self, ctx, &handle_ty, args, span);
                    Ty::Unit
                }
                "try_free" => {
                    self.check_receiver_assignable(ctx, base, span);
                    let _ = check_arg(self, ctx, &handle_ty, args, span);
                    Ty::Bool
                }
                "clear" => {
                    self.check_receiver_assignable(ctx, base, span);
                    if !args.is_empty() {
                        self.err_pub("E1006", format!("`clear` expects no arguments, found {}", args.len()), span);
                    }
                    Ty::Unit
                }
                _ => {
                    self.err_pub(
                        "E1004",
                        format!("no method `{}` on pool type `{}`", m, self.ty_str(&rbase)),
                        span,
                    );
                    for &a in args {
                        let _ = self.check_expr(ctx, a, None);
                    }
                    Ty::Error
                }
            }
        }
        Ty::Thread => {
            match m {
                "wait" => {
                    if !args.is_empty() {
                        self.err_pub("E1006", "`wait` expects no arguments", span);
                    }
                    Ty::Bool
                }
                "wait_msg" => {
                    if args.len() != 1 {
                        self.err_pub("E1006", "`wait_msg` expects 1 argument", span);
                    }
                    if let Some(&a) = args.first() {
                        let arg_ty = self.check_expr(ctx, a, None);
                        let arg_ty = self.finalize_pub(module, a, &arg_ty);
                        let ok = match arg_ty.strip_refined() {
                            Ty::Ref { inner, .. } => matches!(
                                inner.strip_refined(),
                                Ty::ArraySeq { .. } | Ty::Slice { .. }
                            ),
                            _ => false,
                        };
                        if !ok && !arg_ty.is_error() {
                            self.err_pub(
                                "E1004",
                                format!("`wait_msg` expects `&[+]u8`, found `{}`", self.ty_str(&arg_ty)),
                                self.span_of(module, a),
                            );
                        }
                    }
                    Ty::Bool
                }
                _ => {
                    self.err_pub(
                        "E1004",
                        format!("no method `{}` on type `Thread`", m),
                        span,
                    );
                    for &a in args {
                        let _ = self.check_expr(ctx, a, None);
                    }
                    Ty::Error
                }
            }
        }
        Ty::Queue(inner) | Ty::Sender(inner) | Ty::Receiver(inner) => {
            let inner = (**inner).clone();
            let is_queue = matches!(rbase, Ty::Queue(_));
            let is_sender = matches!(rbase, Ty::Sender(_));
            let is_receiver = matches!(rbase, Ty::Receiver(_));
            let put_arg = |s: &mut Self, ctx: &mut FnCtx, a: NodeId, span: Span| {
                let at = s.check_expr(ctx, a, Some(inner.clone()));
                let at = s.finalize_pub(module, a, &at);
                s.check_implicit_copy(module, a, &inner);
                if !s.coerce_pub(ctx, a, &at, &inner) {
                    let sp = s.span_of(module, a);
                    s.mismatch(sp, &inner, &at);
                }
                if Self::is_endpoint_ty(&inner) {
                    s.mark_moved_node(ctx, a);
                }
                let _ = span;
            };
            let unit_compile = |s: &mut Self, n: usize, span: Span| {
                if n != 1 {
                    s.err_pub("E1006", "`limit` expects 1 argument", span);
                }
            };
            match m {
                "put" | "send" => {
                    if is_receiver {
                        self.err_pub("E1004", "`Receiver` has no `put` method; use a `Sender`", span);
                    }
                    if args.len() != 1 {
                        self.err_pub("E1006", format!("`{}` expects 1 argument", m), span);
                    }
                    if let Some(&a) = args.first() { put_arg(self, ctx, a, span); }
                    Ty::Bool
                }
                "get" | "recv" => {
                    if is_sender {
                        self.err_pub("E1004", "`Sender` has no `get` method; use a `Receiver`", span);
                    }
                    if !args.is_empty() {
                        self.err_pub("E1006", format!("`{}` expects no arguments", m), span);
                    }
                    inner
                }
                "poll" | "try_get" => {
                    if is_sender {
                        self.err_pub("E1004", "`Sender` has no `poll` method; use a `Receiver`", span);
                    }
                    if !args.is_empty() {
                        self.err_pub("E1006", format!("`{}` expects no arguments", m), span);
                    }
                    Ty::Optional(Box::new(inner))
                }
                "get_timeout" | "recv_timeout" => {
                    if is_sender {
                        self.err_pub("E1004", "`Sender` has no `get_timeout` method; use a `Receiver`", span);
                    }
                    if args.len() != 1 {
                        self.err_pub("E1006", format!("`{}` expects 1 argument", m), span);
                    }
                    if let Some(&a) = args.first() {
                        let _ = self.check_expr(ctx, a, Some(Ty::Int(IntTy::I64)));
                    }
                    Ty::Optional(Box::new(inner))
                }
                "limit" => {
                    unit_compile(self, args.len(), span);
                    if let Some(&a) = args.first() {
                        let _ = self.check_expr(ctx, a, Some(Ty::Int(IntTy::I64)));
                    }
                    Ty::Unit
                }
                "len" => {
                    if !args.is_empty() {
                        self.err_pub("E1006", "`len` expects no arguments", span);
                    }
                    Ty::Int(IntTy::I64)
                }
                "sender" if is_queue => {
                    if !args.is_empty() { self.err_pub("E1006", "`sender` expects no arguments", span); }
                    Ty::Sender(Box::new(inner))
                }
                "receiver" if is_queue => {
                    if !args.is_empty() { self.err_pub("E1006", "`receiver` expects no arguments", span); }
                    Ty::Receiver(Box::new(inner))
                }
                "split" if is_queue => {
                    if !args.is_empty() { self.err_pub("E1006", "`split` expects no arguments", span); }
                    Ty::Tuple(vec![Ty::Sender(Box::new(inner.clone())), Ty::Receiver(Box::new(inner))])
                }
                "close" if is_sender || is_queue => {
                    if !args.is_empty() { self.err_pub("E1006", "`close` expects no arguments", span); }
                    Ty::Unit
                }
                _ => {
                    self.err_pub(
                        "E1004",
                        format!("no method `{}` on type `{}`", m, self.ty_str(&rbase)),
                        span,
                    );
                    for &a in args {
                        let _ = self.check_expr(ctx, a, None);
                    }
                    Ty::Error
                }
            }
        }
        Ty::Error => Ty::Error,
        other => {
            self.err_pub(
                "E1005",
                format!("no method `{}` on type `{}`", m, self.ty_str(other)),
                span,
            );
            for &a in args {
                let _ = self.check_expr(ctx, a, None);
            }
            Ty::Error
        }
    }
}

fn check_builtin_expr(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    b: Builtin,
    _expected: &Option<Ty>,
    span: Span,
) -> Ty {
    let module = ctx.module;
    let ty = match b {
        Builtin::Copy(e) => {
            if ctx.contract.is_some() || ctx.in_assert {
                self.check_contract_alloc_purity(ctx, "copy", span);
            }
            let t = self.check_expr(ctx, e, None);
            let t = self.finalize_pub(module, e, &t);
            if Self::is_endpoint_ty(&t) {
                self.err_pub(
                    "E1004",
                    format!(
                        "cannot `copy()` queue endpoint of type `{}`; endpoints are moved",
                        self.ty_str(&t)
                    ),
                    span,
                );
            }
            self.set_expr_ty(module, node, t.clone());
            t
        }
        Builtin::Default { type_args } => {
            match type_args.first().map(|&a| self.loaded.modules[module].ast.kind(a).clone()) {
                Some(NodeKind::TypeArg(levy_ast::TypeArgKind::Type(t))) => self.resolve_type_pub(module, t),
                _ => {
                    self.err_pub("E1006", "`default` expects one type argument, e.g. `default.[T]()`", span);
                    Ty::Error
                }
            }
        }
        Builtin::Sizeof(t) => {
            let _ = self.resolve_type_pub(module, t);
            Ty::Int(IntTy::Usize)
        }
        Builtin::Spawn { func, type_args, args, .. } => {
            if ctx.contract.is_some() || ctx.purity == Purity::Pure || ctx.in_assert {
                let d = levy_diag::Diagnostic::error(
                    "E0808",
                    "`spawn` is not allowed in `pure`/contract code",
                    span,
                )
                .primary_label(span, "`spawn` is not allowed here");
                self.diagnostics.push(d);
            }
            if !type_args.is_empty() {
                self.err_pub("E1006", "`spawn` target cannot be generic", span);
            }
            let res = self.resolve_path_expr(Some(ctx), module, &func, span, Some(node));
            match res {
                Resolution::Def(def) => {
                    let d = self.def_clone(def);
                    if let DefKind::Fn(f) = d.kind {
                        if !f.is_thread {
                            self.err_pub(
                                "E1004",
                                format!("`spawn` target `{}` must be declared `thread fn`", f.name),
                                span,
                            );
                        }
                        if args.len() != f.params.len() {
                            self.err_pub(
                                "E1006",
                                format!(
                                    "thread function `{}` expects {} argument{}, found {}",
                                    f.name,
                                    f.params.len(),
                                    if f.params.len() == 1 { "" } else { "s" },
                                    args.len()
                                ),
                                span,
                            );
                        }
                        for (i, &a) in args.iter().enumerate() {
                            if let Some(p) = f.params.get(i) {
                                let at = self.check_expr(ctx, a, Some(p.ty.clone()));
                                let at = self.finalize_pub(module, a, &at);
                                self.reject_escaping_callable(
                                    module,
                                    a,
                                    &at,
                                    &format!("argument to thread `{}`", f.name),
                                );
                                if let Ty::Queue(_) | Ty::Sender(_) | Ty::Receiver(_) = p.ty.strip_refined() {
                                    // Handle arguments are transferred/retained by the worker.
                                } else {
                                    self.check_implicit_copy(module, a, &p.ty);
                                }
                                if !self.coerce_pub(ctx, a, &at, &p.ty) {
                                    let sp = self.span_of(module, a);
                                    self.mismatch(sp, &p.ty, &at);
                                }
                                if Self::is_endpoint_ty(&p.ty) {
                                    self.mark_moved_node(ctx, a);
                                }
                            } else {
                                let _ = self.check_expr(ctx, a, None);
                            }
                        }
                        Ty::Thread
                    } else {
                        self.err_pub("E1004", "`spawn` target is not a function", span);
                        Ty::Error
                    }
                }
                _ => {
                    self.err_pub("E1004", "`spawn` target must name a `thread fn`", span);
                    Ty::Error
                }
            }
        }
    };
    self.set_expr_ty(module, node, ty.clone());
    ty
}

fn check_if(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    let_pat: Option<NodeId>,
    cond: NodeId,
    then_block: NodeId,
    else_branch: Option<NodeId>,
    expected: &Option<Ty>,
    span: Span,
) -> Ty {
    let module = ctx.module;
    let cond_ty = self.check_expr(ctx, cond, None);
    let cond_ty = self.finalize_pub(module, cond, &cond_ty);
    let then_ty;
    if let Some(pat) = let_pat {
        let mut cov = Coverage::default();
        let mut binds = Vec::new();
        ctx.scopes.push(HashMap::new());
        self.check_match_pattern(ctx, pat, &cond_ty, &mut binds, &mut cov);
        for b in binds {
            self.insert_local(ctx, &b.name, b.ty, false, false, b.span, b.node);
        }
        then_ty = self.check_block(ctx, then_block, expected.clone());
        ctx.scopes.pop();
    } else {
        self.require_bool(ctx, cond, &cond_ty, "`if` condition");
        then_ty = self.check_block(ctx, then_block, expected.clone());
    }
    let else_ty = match else_branch {
        Some(eb) => {
            if matches!(self.loaded.modules[module].ast.expr(eb), ExprKind::If { .. }) {
                self.check_expr(ctx, eb, expected.clone())
            } else {
                self.check_block(ctx, eb, expected.clone())
            }
        }
        None => Ty::Unit,
    };
    let result = if let Some(exp) = expected {
        let _ = (then_ty, else_ty, span);
        exp.clone()
    } else if matches!(then_ty, Ty::Unit | Ty::Never) {
        else_ty
    } else if matches!(else_ty, Ty::Unit | Ty::Never) {
        if else_branch.is_some() { then_ty } else { Ty::Unit }
    } else if self.can_coerce_pub(&else_ty, &then_ty) {
        then_ty
    } else if self.can_coerce_pub(&then_ty, &else_ty) {
        else_ty
    } else {
        self.mismatch(
            span,
            &then_ty,
            &else_ty,
        );
        Ty::Error
    };
    self.set_expr_ty(module, node, result.clone());
    result
}

fn check_match(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    scrut: NodeId,
    arms: &[NodeId],
    expected: &Option<Ty>,
    span: Span,
) -> Ty {
    let module = ctx.module;
    let st = self.check_expr(ctx, scrut, None);
    let st = self.finalize_pub(module, scrut, &st);
    let arm_data: Vec<MatchArm> = arms
        .iter()
        .filter_map(|&a| match Some(self.loaded.modules[module].ast.kind(a).clone()) {
            Some(NodeKind::MatchArm(arm)) => Some(arm),
            _ => None,
        })
        .collect();
    let mut cov = if let Ty::Enum { def, .. } = st.strip_refined() {
        if let DefKind::Enum(info) = self.def_clone(*def).kind {
            Coverage { variants: vec![false; info.variants.len()], ..Coverage::default() }
        } else {
            Coverage::default()
        }
    } else {
        Coverage::default()
    };
    let mut result_ty: Option<Ty> = expected.clone();
    for (arm_idx, &arm_id) in arms.iter().enumerate() {
        let arm = &arm_data[arm_idx];
        let mut arm_binds = Vec::new();
        let mut arm_cov = if let Ty::Enum { def, .. } = st.strip_refined() {
            if let DefKind::Enum(info) = self.def_clone(*def).kind {
                Coverage { variants: vec![false; info.variants.len()], ..Coverage::default() }
            } else {
                Coverage::default()
            }
        } else {
            Coverage::default()
        };
        ctx.scopes.push(HashMap::new());
        self.check_match_pattern(ctx, arm.pat, &st, &mut arm_binds, &mut arm_cov);
        for b in arm_binds {
            self.insert_local(ctx, &b.name, b.ty, false, false, b.span, b.node);
        }
        if let Some(g) = arm.guard {
            let gt = self.check_expr(ctx, g, Some(Ty::Bool));
            self.require_bool(ctx, g, &gt, "match guard");
        }
        let body_exp = result_ty.clone();
        let bt = self.check_expr(ctx, arm.body, body_exp.clone());
        let bt = self.finalize_pub(module, arm.body, &bt);
        if let Some(rt) = &result_ty {
            if !self.coerce_pub(ctx, arm.body, &bt, rt) {
                let sp = self.span_of(module, arm.body);
                self.mismatch(sp, rt, &bt);
            }
        } else if !matches!(bt, Ty::Unit | Ty::Never) {
            result_ty = Some(bt.clone());
        } else if result_ty.is_none() {
            result_ty = Some(bt.clone());
        }
        ctx.scopes.pop();
        if arm.guard.is_none() {
            // Unreachable arm check against previously merged coverage.
            if self.arm_subsumed(&cov, &arm_cov, &st) {
                self.err_pub("E0402", "unreachable `match` arm", arm.span);
            }
            self.merge_coverage(&mut cov, &arm_cov);
        }
        let _ = arm_id;
    }
    // Exhaustiveness.
    self.check_exhaustive(&cov, &st, span, self.span_of(module, scrut));
    let result = result_ty.unwrap_or(Ty::Unit);
    self.set_expr_ty(module, node, result.clone());
    result
}

fn arm_subsumed(&self, cov: &Coverage, arm: &Coverage, st: &Ty) -> bool {
    if cov.wildcard {
        return true;
    }
    if arm.wildcard {
        return false;
    }
    match st.strip_refined() {
        Ty::Enum { .. } => {
            arm.variants.iter().zip(cov.variants.iter()).any(|(a, c)| *a && *c)
        }
        Ty::Bool => (arm.bools[0] && cov.bools[0]) || (arm.bools[1] && cov.bools[1]),
        Ty::Optional(inner) => {
            if arm.null && cov.null {
                return true;
            }
            if arm.some && cov.some {
                match (&arm.some_inner, &cov.some_inner) {
                    (Some(a), Some(c)) => {
                        return self.coverage_subsumes(c, a, inner);
                    }
                    _ => return true,
                }
            }
            false
        }
        Ty::ErrorUnion(ok, err) => {
            if arm.ok && cov.ok {
                match (&arm.ok_inner, &cov.ok_inner) {
                    (Some(a), Some(c)) => {
                        if self.coverage_subsumes(c, a, ok) {
                            return true;
                        }
                    }
                    _ => return true,
                }
            }
            if arm.err && cov.err {
                match (&arm.err_inner, &cov.err_inner) {
                    (Some(a), Some(c)) => {
                        if self.coverage_subsumes(c, a, err) {
                            return true;
                        }
                    }
                    _ => return true,
                }
            }
            false
        }
        _ => false,
    }
}

fn merge_coverage(&self, cov: &mut Coverage, arm: &Coverage) {
    cov.wildcard |= arm.wildcard;
    if cov.variants.len() < arm.variants.len() {
        cov.variants.resize(arm.variants.len(), false);
    }
    for (i, a) in arm.variants.iter().enumerate() {
        cov.variants[i] |= *a;
    }
    cov.bools[0] |= arm.bools[0];
    cov.bools[1] |= arm.bools[1];
    cov.null |= arm.null;
    cov.some |= arm.some;
    cov.ok |= arm.ok;
    cov.err |= arm.err;
    self.merge_inner(&mut cov.some_inner, &arm.some_inner);
    self.merge_inner(&mut cov.ok_inner, &arm.ok_inner);
    self.merge_inner(&mut cov.err_inner, &arm.err_inner);
    cov.other |= arm.other;
}

fn merge_inner(&self, slot: &mut Option<Box<Coverage>>, add: &Option<Box<Coverage>>) {
    if let Some(a) = add {
        match slot {
            None => *slot = Some(a.clone()),
            Some(existing) => self.merge_coverage(existing, a),
        }
    }
}

fn coverage_is_total(&self, cov: &Coverage, ty: &Ty) -> bool {
    if cov.wildcard {
        return true;
    }
    match ty.strip_refined() {
        Ty::Error | Ty::Never | Ty::Unit => true,
        Ty::Bool => cov.bools[0] && cov.bools[1],
        Ty::Enum { def, .. } => {
            let info = match self.def_clone(*def).kind {
                DefKind::Enum(e) => e,
                _ => return true,
            };
            info.variants
                .iter()
                .enumerate()
                .all(|(i, _)| cov.variants.get(i).copied().unwrap_or(false))
        }
        Ty::Optional(inner) => {
            cov.null
                && cov.some
                && cov
                    .some_inner
                    .as_ref()
                    .map(|c| self.coverage_is_total(c, inner))
                    .unwrap_or(false)
        }
        Ty::ErrorUnion(ok, err) => {
            cov.ok
                && cov.err
                && cov
                    .ok_inner
                    .as_ref()
                    .map(|c| self.coverage_is_total(c, ok))
                    .unwrap_or(false)
                && cov
                    .err_inner
                    .as_ref()
                    .map(|c| self.coverage_is_total(c, err))
                    .unwrap_or(false)
        }
        Ty::Int(_) => cov.other,
        Ty::Float(_) => cov.other,
        Ty::Slice { .. } => cov.other,
        _ => cov.wildcard || cov.other,
    }
}

fn coverage_subsumes(&self, prev: &Coverage, arm: &Coverage, ty: &Ty) -> bool {
    if prev.wildcard {
        return true;
    }
    if arm.wildcard {
        return false;
    }
    match ty.strip_refined() {
        Ty::Error | Ty::Never | Ty::Unit => true,
        Ty::Bool => (arm.bools[0] && prev.bools[0]) || (arm.bools[1] && prev.bools[1]),
        Ty::Enum { .. } => {
            arm.variants.iter().zip(prev.variants.iter()).any(|(a, p)| *a && *p)
                && self.coverage_is_total(prev, ty)
        }
        Ty::Optional(inner) => {
            if arm.null && prev.null {
                return true;
            }
            if arm.some && prev.some {
                return match (&arm.some_inner, &prev.some_inner) {
                    (Some(a), Some(p)) => self.coverage_subsumes(p, a, inner),
                    _ => true,
                };
            }
            false
        }
        Ty::ErrorUnion(ok, err) => {
            if arm.ok && prev.ok {
                return match (&arm.ok_inner, &prev.ok_inner) {
                    (Some(a), Some(p)) => self.coverage_subsumes(p, a, ok),
                    _ => true,
                };
            }
            if arm.err && prev.err {
                return match (&arm.err_inner, &prev.err_inner) {
                    (Some(a), Some(p)) => self.coverage_subsumes(p, a, err),
                    _ => true,
                };
            }
            false
        }
        _ => false,
    }
}

fn check_exhaustive(&mut self, cov: &Coverage, st: &Ty, span: Span, scrut: Span) {
    if cov.wildcard || st.is_error() {
        return;
    }
    match st.strip_refined() {
        Ty::Enum { def, .. } => {
            let info = match self.def_clone(*def).kind {
                DefKind::Enum(e) => e,
                _ => return,
            };
            for (i, v) in info.variants.iter().enumerate() {
                if !cov.variants.get(i).copied().unwrap_or(false) {
                    let display = match &v.kind {
                        VariantKindInfo::Unit => format!("{}.{}", info.name, v.name),
                        VariantKindInfo::Tuple(_) => format!("{}.{}(..)", info.name, v.name),
                        VariantKindInfo::Struct(_) => format!("{}.{} {{ .. }}", info.name, v.name),
                    };
                    let arm_hint = match &v.kind {
                        VariantKindInfo::Unit => format!("{}.{}", info.name, v.name),
                        VariantKindInfo::Tuple(ts) => format!(
                            "{}.{}({})",
                            info.name,
                            v.name,
                            vec!["_"; ts.len()].join(", ")
                        ),
                        VariantKindInfo::Struct(fs) => format!(
                            "{}.{} {{ {} }}",
                            info.name,
                            v.name,
                            fs.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ")
                        ),
                    };
                    let d = levy_diag::Diagnostic::error(
                        "E0401",
                        format!(
                            "non-exhaustive `match`: variant `{}` not covered",
                            display
                        ),
                        scrut,
                    )
                    .primary_label(scrut, format!("patterns do not cover all cases of `{}`", info.name))
                    .context(span)
                    .help(format!(
                        "add an arm for `{}` or a catch-all `_ => ...`",
                        arm_hint
                    ));
                    self.diagnostics.push(d);
                    return;
                }
            }
        }
        Ty::Bool => {
            for b in [false, true] {
                let idx = b as usize;
                if !cov.bools[idx] {
                    let d = levy_diag::Diagnostic::error(
                        "E0401",
                        format!("non-exhaustive `match`: `{}` not covered", b),
                        span,
                    )
                    .help(format!("add an arm for `{}` or a catch-all `_ => ...`", b));
                    self.diagnostics.push(d);
                    return;
                }
            }
        }
        Ty::Optional(inner) => {
            let some_ok = cov.some
                && cov
                    .some_inner
                    .as_ref()
                    .map(|c| self.coverage_is_total(c, inner))
                    .unwrap_or(false);
            if !cov.null || !some_ok {
                let missing = if !cov.null { "null" } else { "Some(..)" };
                let d = levy_diag::Diagnostic::error(
                    "E0401",
                    format!("non-exhaustive `match`: `{}` not covered", missing),
                    span,
                )
                .help("add an arm for the missing case or a catch-all `_ => ...`");
                self.diagnostics.push(d);
            }
        }
        Ty::ErrorUnion(ok, err) => {
            let ok_ok = cov.ok
                && cov
                    .ok_inner
                    .as_ref()
                    .map(|c| self.coverage_is_total(c, ok))
                    .unwrap_or(false);
            let err_ok = cov.err
                && cov
                    .err_inner
                    .as_ref()
                    .map(|c| self.coverage_is_total(c, err))
                    .unwrap_or(false);
            if !ok_ok || !err_ok {
                let missing = if !ok_ok { "Ok(..)" } else { "Err(..)" };
                let d = levy_diag::Diagnostic::error(
                    "E0401",
                    format!("non-exhaustive `match`: `{}` not covered", missing),
                    span,
                )
                .help("add an arm for the missing case or a catch-all `_ => ...`");
                self.diagnostics.push(d);
            }
        }
        _ => {
            let d = levy_diag::Diagnostic::error(
                "E0401",
                "non-exhaustive `match`: a catch-all `_` arm is required",
                span,
            )
            .help("add an unguarded `_ => ...` arm");
            self.diagnostics.push(d);
        }
    }
}

fn check_match_pattern(
    &mut self,
    ctx: &mut FnCtx,
    pat: NodeId,
    ty: &Ty,
    binds: &mut Vec<PatBind>,
    cov: &mut Coverage,
) {
    let module = ctx.module;
    let pk = match self.loaded.modules[module].ast.pattern(pat).cloned() {
        Some(p) => p,
        None => return,
    };
    let pspan = self.span_of(module, pat);
    match pk {
        PatternKind::Wildcard => {
            cov.wildcard = true;
        }
        PatternKind::Error => {}
        PatternKind::Null => {
            match ty.strip_refined() {
                Ty::Optional(_) | Ty::Error => {}
                other => {
                    self.err_pub(
                        "E1004",
                        format!("`null` pattern cannot match value of type `{}`", self.ty_str(other)),
                        pspan,
                    );
                }
            }
            cov.null = true;
        }
        PatternKind::Bool(b) => {
            if !matches!(ty.strip_refined(), Ty::Bool | Ty::Error) {
                self.err_pub(
                    "E1004",
                    format!(
                        "boolean pattern `{}` cannot match value of type `{}`",
                        b,
                        self.ty_str(ty)
                    ),
                    pspan,
                );
            }
            cov.bools[b as usize] = true;
        }
        PatternKind::IntRange { start, end, inclusive } => {
            let int_ty = ty.strip_refined().as_int();
            if int_ty.is_none() && !ty.is_error() {
                self.err_pub(
                    "E1004",
                    format!("integer pattern cannot match value of type `{}`", self.ty_str(ty)),
                    pspan,
                );
            } else if let Some(it) = int_ty {
                let v = if start.neg { -(start.value as i128) } else { start.value as i128 };
                if !it.fits(v) {
                    self.err_pub(
                        "E1004",
                        format!("integer pattern `{}` does not fit in type `{}`", v, it.name()),
                        pspan,
                    );
                }
                if let Some(e) = end {
                    let ev = if e.neg { -(e.value as i128) } else { e.value as i128 };
                    if (!inclusive && ev <= v) || (inclusive && ev < v) {
                        self.err_pub("E1004", "empty integer range pattern", pspan);
                    }
                }
            }
            cov.other = true;
        }
        PatternKind::CharRange { .. } => {
            cov.other = true;
        }
        PatternKind::Str(_) => {
            let ok = matches!(
                ty.strip_refined(),
                Ty::Slice { inner, .. } if matches!(inner.as_ref(), Ty::Int(IntTy::U8))
            );
            if !ok && !ty.is_error() {
                self.err_pub(
                    "E1004",
                    format!("string pattern cannot match value of type `{}`", self.ty_str(ty)),
                    pspan,
                );
            }
            cov.other = true;
        }
        PatternKind::Tuple(elems) => {
            match ty.strip_refined() {
                Ty::Tuple(ts) => {
                    if ts.len() != elems.len() {
                        self.err_pub(
                            "E1004",
                            format!(
                                "tuple pattern has {} elements but value has {}",
                                elems.len(),
                                ts.len()
                            ),
                            pspan,
                        );
                    }
                    for (i, e) in elems.iter().enumerate() {
                        let et = ts.get(i).cloned().unwrap_or(Ty::Error);
                        let mut elem_cov = Coverage::default();
                        self.check_match_pattern(ctx, *e, &et, binds, &mut elem_cov);
                    }
                }
                Ty::Unit if elems.is_empty() => {}
                Ty::Error => {}
                other => {
                    self.err_pub(
                        "E1004",
                        format!("tuple pattern cannot match value of type `{}`", self.ty_str(other)),
                        pspan,
                    );
                }
            }
        }
        PatternKind::Or(alts) => {
            for (i, alt) in alts.iter().enumerate() {
                let mut alt_cov = Coverage {
                    variants: cov.variants.clone(),
                    ..Coverage::default()
                };
                // Clear inherited variant marks for per-arm coverage.
                for v in &mut alt_cov.variants {
                    *v = false;
                }
                if i == 0 {
                    self.check_match_pattern(ctx, *alt, ty, binds, &mut alt_cov);
                } else {
                    let mut ignored_binds = Vec::new();
                    self.check_match_pattern(ctx, *alt, ty, &mut ignored_binds, &mut alt_cov);
                    if !ignored_binds.is_empty() && !binds.is_empty() {
                        // Bindings in alternatives must agree; basic arity check.
                        for (j, ib) in ignored_binds.iter().enumerate() {
                            if let Some(b) = binds.get(j) {
                                if b.name != ib.name || b.ty != ib.ty {
                                    self.err_pub(
                                        "E1004",
                                        "all alternatives in an or-pattern must bind the same names with the same types",
                                        self.span_of(module, *alt),
                                    );
                                }
                            } else {
                                self.err_pub(
                                    "E1004",
                                    "all alternatives in an or-pattern must bind the same names",
                                    self.span_of(module, *alt),
                                );
                            }
                        }
                    }
                }
                cov.wildcard |= alt_cov.wildcard;
                for (c, a) in cov.variants.iter_mut().zip(alt_cov.variants.iter()) {
                    *c |= *a;
                }
                cov.bools[0] |= alt_cov.bools[0];
                cov.bools[1] |= alt_cov.bools[1];
                cov.null |= alt_cov.null;
                cov.some |= alt_cov.some;
                cov.ok |= alt_cov.ok;
                cov.err |= alt_cov.err;
                self.merge_inner(&mut cov.some_inner, &alt_cov.some_inner);
                self.merge_inner(&mut cov.ok_inner, &alt_cov.ok_inner);
                self.merge_inner(&mut cov.err_inner, &alt_cov.err_inner);
                cov.other |= alt_cov.other;
            }
        }
        PatternKind::Path { qual, variant, sub } => {
            if variant.is_none() && matches!(sub, PatternSub::None) && qual.len() == 1 {
                // A bare identifier pattern binds a new local (catch-all).
                cov.wildcard = true;
                binds.push(PatBind {
                    name: qual[0].text.clone(),
                    ty: ty.clone(),
                    span: qual[0].span,
                    node: Some(pat),
                });
                return;
            }
            match ty.strip_refined() {
                Ty::Enum { def, args: eargs, .. } => {
                    let def = *def;
                    let eargs = eargs.clone();
                    let info = match self.def_clone(def).kind {
                        DefKind::Enum(e) => e,
                        _ => return,
                    };
                    let vname = variant
                        .as_ref()
                        .map(|n| n.text.clone())
                        .or_else(|| qual.last().map(|n| n.text.clone()))
                        .unwrap_or_default();
                    // If variant is `Some`, qual may be the enum type name.
                    let resolved_vname = if info.variants.iter().any(|v| v.name == vname) {
                        vname
                    } else if variant.is_none() {
                        qual.last().map(|n| n.text.clone()).unwrap_or_default()
                    } else {
                        vname
                    };
                    let Some(vi) = info.variants.iter().position(|v| v.name == resolved_vname) else {
                        self.err_pub(
                            "E1004",
                            format!("enum `{}` has no variant `{}`", info.name, resolved_vname),
                            pspan,
                        );
                        return;
                    };
                    if cov.variants.len() < info.variants.len() {
                        cov.variants.resize(info.variants.len(), false);
                    }
                    cov.variants[vi] = true;
                    let subst_variants = self.variants_with_args_inst(&info.variants, def, &eargs);
                    self.bind_variant_subpattern(
                        ctx,
                        pat,
                        &subst_variants[vi].kind,
                        &info.name,
                        &info.variants[vi].name,
                        &sub,
                        binds,
                        cov,
                    );
                }
                Ty::Optional(inner) => {
                    let name = variant
                        .as_ref()
                        .map(|n| n.text.as_str())
                        .or_else(|| qual.last().map(|n| n.text.as_str()))
                        .unwrap_or("");
                    if name == "Some" {
                        cov.some = true;
                        let inner_ty = (**inner).clone();
                        match sub {
                            PatternSub::Tuple(ps) => {
                                if ps.len() != 1 {
                                    self.err_pub("E1004", "`Some` pattern expects 1 payload", pspan);
                                }
                                if let Some(&p) = ps.first() {
                                    let mut icov = Coverage::default();
                                    self.check_match_pattern(ctx, p, &inner_ty, binds, &mut icov);
                                    self.merge_inner(&mut cov.some_inner, &Some(Box::new(icov)));
                                }
                            }
                            PatternSub::None => {
                                // `Some` without payload is not valid for a payload optional
                                // unless optional of unit; report.
                                self.err_pub(
                                    "E1004",
                                    "`Some` pattern requires a payload pattern, e.g. `Some(x)`",
                                    pspan,
                                );
                            }
                            PatternSub::Struct { .. } => {
                                self.err_pub("E1004", "invalid `Some` pattern shape", pspan);
                            }
                        }
                    } else {
                        self.err_pub(
                            "E1004",
                            format!("unknown optional pattern `{}`; expected `Some(..)` or `null`", name),
                            pspan,
                        );
                    }
                }
                Ty::ErrorUnion(ok, err) => {
                    let name = variant
                        .as_ref()
                        .map(|n| n.text.as_str())
                        .or_else(|| qual.last().map(|n| n.text.as_str()))
                        .unwrap_or("");
                    let (is_ok, inner_ty) = if name == "Ok" {
                        (true, (**ok).clone())
                    } else if name == "Err" {
                        (false, (**err).clone())
                    } else {
                        self.err_pub(
                            "E1004",
                            format!("unknown error-union pattern `{}`; expected `Ok(..)` or `Err(..)`", name),
                            pspan,
                        );
                        return;
                    };
                    if is_ok { cov.ok = true; } else { cov.err = true; }
                    match sub {
                        PatternSub::Tuple(ps) => {
                            if ps.len() != 1 {
                                self.err_pub("E1004", format!("`{}` pattern expects 1 payload", name), pspan);
                            }
                            if let Some(&p) = ps.first() {
                                let mut icov = Coverage::default();
                                self.check_match_pattern(ctx, p, &inner_ty, binds, &mut icov);
                                if is_ok {
                                    self.merge_inner(&mut cov.ok_inner, &Some(Box::new(icov)));
                                } else {
                                    self.merge_inner(&mut cov.err_inner, &Some(Box::new(icov)));
                                }
                            }
                        }
                        PatternSub::None => {
                            self.err_pub(
                                "E1004",
                                format!("`{}` pattern requires a payload pattern", name),
                                pspan,
                            );
                        }
                        PatternSub::Struct { .. } => {
                            self.err_pub("E1004", "invalid error-union pattern shape", pspan);
                        }
                    }
                }
                Ty::Error => {}
                other => {
                    self.err_pub(
                        "E1004",
                        format!(
                            "pattern `{}` cannot match value of type `{}`",
                            qual.last().map(|n| n.text.as_str()).unwrap_or("?"),
                            self.ty_str(other)
                        ),
                        pspan,
                    );
                }
            }
        }
    }
}

fn bind_variant_subpattern(
    &mut self,
    ctx: &mut FnCtx,
    pat_node: NodeId,
    kind: &VariantKindInfo,
    ename: &str,
    vname: &str,
    sub: &PatternSub,
    binds: &mut Vec<PatBind>,
    cov: &mut Coverage,
) {
    let module = ctx.module;
    let pspan = self.span_of(module, pat_node);
    match (kind, sub) {
        (VariantKindInfo::Unit, PatternSub::None) => {}
        (VariantKindInfo::Unit, _) => {
            self.err_pub(
                "E1004",
                format!("unit variant `{}.{}` has no payload pattern", ename, vname),
                pspan,
            );
        }
        (VariantKindInfo::Tuple(tys), PatternSub::Tuple(ps)) => {
            if ps.len() != tys.len() {
                self.err_pub(
                    "E1004",
                    format!(
                        "variant `{}.{}` has {} field(s) but pattern has {}",
                        ename,
                        vname,
                        tys.len(),
                        ps.len()
                    ),
                    pspan,
                );
            }
            for (i, &p) in ps.iter().enumerate() {
                let pt = tys.get(i).cloned().unwrap_or(Ty::Error);
                let mut tmp_cov = cov.clone();
                for v in &mut tmp_cov.variants { *v = false; }
                self.check_match_pattern(ctx, p, &pt, binds, &mut tmp_cov);
            }
        }
        (VariantKindInfo::Tuple(_), PatternSub::None) => {
            self.err_pub(
                "E1004",
                format!("variant `{}.{}` requires a payload pattern", ename, vname),
                pspan,
            );
        }
        (VariantKindInfo::Struct(fields), PatternSub::Struct { fields: pats, rest }) => {
            let mut seen = Vec::new();
            for &fp in pats {
                let fpv = match Some(self.loaded.modules[module].ast.kind(fp).clone()) {
                    Some(NodeKind::FieldPat(f)) => f,
                    _ => continue,
                };
                let Some(finfo) = fields.iter().find(|f| f.name == fpv.name.text) else {
                    self.err_pub(
                        "E1004",
                        format!(
                            "variant `{}.{}` has no field `{}`",
                            ename, vname, fpv.name.text
                        ),
                        fpv.name.span,
                    );
                    continue;
                };
                seen.push(fpv.name.text.clone());
                if let Some(p) = fpv.pat {
                    let mut tmp_cov = cov.clone();
                    for v in &mut tmp_cov.variants { *v = false; }
                    self.check_match_pattern(ctx, p, &finfo.ty, binds, &mut tmp_cov);
                } else {
                    binds.push(PatBind {
                        name: fpv.name.text.clone(),
                        ty: finfo.ty.clone(),
                        span: fpv.name.span,
                        node: Some(fp),
                    });
                }
            }
            if !*rest {
                for f in fields {
                    if !seen.contains(&f.name) {
                        self.err_pub(
                            "E1004",
                            format!(
                                "pattern for `{}.{}` is missing field `{}`; add `{}` or `..`",
                                ename, vname, f.name, f.name
                            ),
                            pspan,
                        );
                    }
                }
            }
        }
        (VariantKindInfo::Struct(_), PatternSub::None) => {
            if vname == "Rect" {
                // no special-case; any struct variant without braces is an error
            }
            self.err_pub(
                "E1004",
                format!(
                    "struct variant `{}.{}` requires a field pattern, e.g. `{}.{} {{ .. }}`",
                    ename, vname, ename, vname
                ),
                pspan,
            );
        }
        _ => {
            self.err_pub(
                "E1004",
                format!("payload pattern does not match variant `{}.{}`", ename, vname),
                pspan,
            );
        }
    }
}

fn check_for(
    &mut self,
    ctx: &mut FnCtx,
    node: NodeId,
    binding: &ForBinding,
    iter: NodeId,
    range_end: Option<(NodeId, bool)>,
    contracts: Vec<LoopContract>,
    body: NodeId,
    span: Span,
) -> Ty {
    let module = ctx.module;
    ctx.scopes.push(HashMap::new());
    if let Some((end_node, _incl)) = range_end {
        let lo_raw = self.check_expr(ctx, iter, None);
        let lo_is_lit = self.lit_value(module, iter).is_some();
        let lo = self.finalize_pub(module, iter, &lo_raw);
        let hi_raw = self.check_expr(ctx, end_node, None);
        let hi_is_lit = self.lit_value(module, end_node).is_some();
        let hi_pre = self.finalize_pub(module, end_node, &hi_raw);
        let lo_ty = if lo_is_lit {
            let target = if hi_pre.is_int() {
                hi_pre.clone()
            } else {
                Ty::Int(IntTy::I64)
            };
            self.adapt_literal(module, iter, &target);
            let t = self.expr_ty(module, iter);
            if t.is_error() { target } else { t }
        } else {
            lo
        };
        let hi = if hi_is_lit && lo_ty.is_int() {
            self.adapt_literal(module, end_node, &lo_ty);
            let t = self.expr_ty(module, end_node);
            if t.is_error() { hi_pre } else { t }
        } else {
            hi_pre
        };
        if !lo_ty.is_int() && !lo_ty.is_error() {
            self.err_pub(
                "E0303",
                format!("range bounds must be integers, found `{}`", self.ty_str(&lo_ty)),
                span,
            );
        }
        if !self.coerce_pub(ctx, end_node, &hi, &lo_ty) {
            self.mismatch(span, &lo_ty, &hi);
        }
        let bty = if binding.first_ty.is_some() {
            self.resolve_type_pub(module, binding.first_ty.unwrap())
        } else {
            lo_ty
        };
        if !binding.first_wildcard {
            self.insert_local(
                ctx,
                &binding.first.text,
                bty,
                false,
                false,
                binding.first.span,
                None,
            );
        }
        if let Some(second) = &binding.second {
            if !binding.second_wildcard {
                let sty = binding
                    .second_ty
                    .map(|t| self.resolve_type_pub(module, t))
                    .unwrap_or(Ty::Int(IntTy::I64));
                self.insert_local(ctx, &second.text, sty, false, false, second.span, None);
            }
        }
    } else {
        let it = self.check_expr(ctx, iter, None);
        let it = self.finalize_pub(module, iter, &it);
        let elem_ty = match it.strip_refined() {
            Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } | Ty::Slice { inner: elem, .. } => {
                (**elem).clone()
            }
            Ty::Error => Ty::Error,
            other => {
                self.err_pub(
                    "E1004",
                    format!("cannot iterate over value of type `{}`", self.ty_str(other)),
                    span,
                );
                Ty::Error
            }
        };
        let mutable_base = self.place_info(ctx, iter).map(|p| p.mutable).unwrap_or(false);
        let bty = if binding.by_ref {
            Ty::Ref { is_const: !mutable_base, inner: Box::new(elem_ty.clone()) }
        } else if self.ty_is_fixed(&elem_ty) {
            elem_ty
        } else {
            // Variable/resizable elements are bound by read-only reference to
            // avoid an implicit O(n) copy (M8 §4.3).
            Ty::Ref { is_const: true, inner: Box::new(elem_ty) }
        };
        if !binding.first_wildcard {
            self.insert_local(
                ctx,
                &binding.first.text,
                bty,
                false,
                false,
                binding.first.span,
                None,
            );
        }
        if let Some(second) = &binding.second {
            if !binding.second_wildcard {
                self.insert_local(
                    ctx,
                    &second.text,
                    Ty::Int(IntTy::I64),
                    false,
                    false,
                    second.span,
                    None,
                );
            }
        }
    }
    if !contracts.is_empty() {
        let hdr_end = match range_end {
            Some((end_node, _)) => self.span_of(module, end_node).end,
            None => self.span_of(module, iter).end,
        };
        let hdr = Span { source: span.source, start: span.start, end: hdr_end.max(span.start) };
        self.check_loop_contracts(ctx, &contracts, hdr);
    }
    ctx.loop_depth += 1;
    let _ = self.check_block(ctx, body, Some(Ty::Unit));
    ctx.loop_depth -= 1;
    ctx.scopes.pop();
    self.set_expr_ty(module, node, Ty::Unit);
    Ty::Unit
}

fn place_info(&mut self, ctx: &FnCtx, node: NodeId) -> Option<PlaceInfo> {
    let module = ctx.module;
    let node_ty = self.module_infos[module].node_types[node.0 as usize].clone();
    match self.loaded.modules[module].ast.expr(node).clone() {
        ExprKind::Path { qual, .. } if qual.len() == 1 => {
            let lid = ctx.lookup_local(&qual[0].text)?;
            let info = self.local_info(lid).clone();
            Some(PlaceInfo {
                ty: info.ty,
                mutable: info.mutable,
                is_const: info.is_const,
                root_local: Some(lid),
                root_name: Some(info.name),
                decl_span: info.decl_span,
            })
        }
        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
            let mut info = self.place_info(ctx, base)?;
            let bty = self.module_infos[module].node_types[base.0 as usize].clone();
            if let Ty::Ref { is_const, .. } = bty.strip_refined() {
                info.mutable = !*is_const;
                info.is_const = *is_const;
            }
            info.ty = node_ty;
            Some(info)
        }
        ExprKind::Index { base, .. } => {
            let mut info = self.place_info(ctx, base)?;
            let bty = self.module_infos[module].node_types[base.0 as usize].clone();
            if let Ty::Ref { is_const, .. } | Ty::Slice { is_const, .. } = bty.strip_refined() {
                info.mutable = !*is_const;
                info.is_const = *is_const;
            }
            info.ty = node_ty;
            Some(info)
        }
        ExprKind::Unary { op: UnaryOp::Deref, expr } => {
            let ety = self.module_infos[module].node_types[expr.0 as usize].clone();
            if let Ty::Ref { is_const, .. } = ety.strip_refined() {
                let mut info = self.place_info(ctx, expr).unwrap_or(PlaceInfo {
                    ty: ety.clone(),
                    mutable: !*is_const,
                    is_const: *is_const,
                    root_local: None,
                    root_name: None,
                    decl_span: self.loaded.modules[module].ast.span(node),
                });
                info.mutable = !*is_const;
                info.is_const = *is_const;
                info.ty = node_ty;
                Some(info)
            } else {
                self.place_info(ctx, expr)
            }
        }
        _ => None,
    }
}

}

fn m9_walk_node(
    ast: &Ast,
    module: &usize,
    node: NodeId,
    in_defer: bool,
    resolutions: &[Resolution],
    mono_infos: &[Option<crate::types::MonoCallInfo>],
    calls: &mut Vec<u32>,
    bails: &mut Vec<(u32, Span)>,
    defer_calls: &mut Vec<(u32, Span)>,
    refs: &mut Vec<(u32, Span)>,
) {
    if let Some(Resolution::Def(def)) = resolutions.get(node.0 as usize) {
        refs.push((def.0, ast.span(node)));
    }
    match ast.kind(node) {
        NodeKind::Block(b) => {
            for s in &b.stmts {
                m9_walk_node(ast, module, *s, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            if let Some(t) = b.tail {
                m9_walk_node(ast, module, t, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
        }
        NodeKind::Stmt(st) => match st {
            StmtKind::Let { init, .. } => {
                if let Some(i) = init {
                    m9_walk_node(ast, module, *i, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
            }
            StmtKind::Defer { body, .. } => {
                m9_walk_node(ast, module, *body, true, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            StmtKind::Guard { kind, .. } => match kind {
                GuardKind::Let { expr, else_block, .. } => {
                    m9_walk_node(ast, module, *expr, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                    m9_walk_node(ast, module, *else_block, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
                GuardKind::Expr { cond, else_block, .. } => {
                    m9_walk_node(ast, module, *cond, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                    if let Some(e) = else_block {
                        m9_walk_node(ast, module, *e, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                    }
                }
            },
            StmtKind::Assert { cond, .. } => {
                m9_walk_node(ast, module, *cond, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            StmtKind::Assign { lhs, rhs, .. } => {
                m9_walk_node(ast, module, *lhs, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                m9_walk_node(ast, module, *rhs, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            StmtKind::Expr { expr, .. } => {
                m9_walk_node(ast, module, *expr, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
        },
        NodeKind::Expr(ex) => match ex {
            ExprKind::Call { callee, args } => {
                if let Some(Resolution::Def(def)) = resolutions.get(callee.0 as usize) {
                    let mut target = def.0;
                    if let Some(Some(mono)) = mono_infos.get(node.0 as usize) {
                        if mono.def.0 != u32::MAX {
                            target = mono.def.0;
                        }
                    }
                    calls.push(target);
                    if in_defer {
                        defer_calls.push((target, ast.span(node)));
                    }
                }
                m9_walk_node(ast, module, *callee, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                for a in args {
                    m9_walk_node(ast, module, *a, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
            }
            ExprKind::Bail { expr, .. } => {
                if let Some(Resolution::Def(def)) = resolutions.get(node.0 as usize) {
                    bails.push((def.0, ast.span(node)));
                }
                m9_walk_node(ast, module, *expr, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::Unary { expr, .. } | ExprKind::Cast { expr, .. } | ExprKind::Try(expr)
            | ExprKind::Bang(expr) => {
                m9_walk_node(ast, module, *expr, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                m9_walk_node(ast, module, *lhs, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                m9_walk_node(ast, module, *rhs, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
                m9_walk_node(ast, module, *base, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::Index { base, index } => {
                m9_walk_node(ast, module, *base, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                m9_walk_node(ast, module, *index, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::Slice { base, lo, hi, .. } => {
                m9_walk_node(ast, module, *base, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                if let Some(l) = lo {
                    m9_walk_node(ast, module, *l, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
                if let Some(h) = hi {
                    m9_walk_node(ast, module, *h, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
            }
            ExprKind::If { cond, then_block, else_branch, .. } => {
                m9_walk_node(ast, module, *cond, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                m9_walk_node(ast, module, *then_block, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                if let Some(e) = else_branch {
                    m9_walk_node(ast, module, *e, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
            }
            ExprKind::Match { scrut, arms } => {
                m9_walk_node(ast, module, *scrut, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                for a in arms {
                    if let NodeKind::MatchArm(arm) = ast.kind(*a) {
                        if let Some(g) = arm.guard {
                            m9_walk_node(ast, module, g, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                        }
                        m9_walk_node(ast, module, arm.body, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                    }
                }
            }
            ExprKind::While { cond, body, .. } => {
                m9_walk_node(ast, module, *cond, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                m9_walk_node(ast, module, *body, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::For { iter, range_end, body, .. } => {
                m9_walk_node(ast, module, *iter, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                if let Some((e, _)) = range_end {
                    m9_walk_node(ast, module, *e, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
                m9_walk_node(ast, module, *body, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::Loop { body } | ExprKind::Block(body) | ExprKind::Closure { body, .. } => {
                m9_walk_node(ast, module, *body, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::Return(e) => {
                if let Some(i) = e {
                    m9_walk_node(ast, module, *i, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
            }
            ExprKind::Break(e) => {
                if let Some(i) = e {
                    m9_walk_node(ast, module, *i, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
            }
            ExprKind::Tuple(es) => {
                for e in es {
                    m9_walk_node(ast, module, *e, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
            }
            ExprKind::ArrayLit(ArrayElems::List(es)) => {
                for e in es {
                    m9_walk_node(ast, module, *e, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
            }
            ExprKind::ArrayLit(ArrayElems::Repeat(v, c)) => {
                m9_walk_node(ast, module, *v, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                m9_walk_node(ast, module, *c, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::StructLit { fields, .. } => {
                for f in fields {
                    if let NodeKind::FieldInit(fi) = ast.kind(*f) {
                        m9_walk_node(ast, module, fi.value, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                    }
                }
            }
            ExprKind::Builtin(Builtin::Copy(e)) => {
                m9_walk_node(ast, module, *e, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::Builtin(Builtin::Spawn { args, .. }) => {
                for a in args {
                    m9_walk_node(ast, module, *a, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                }
            }
            ExprKind::Quant { lo, hi, body, .. } => {
                m9_walk_node(ast, module, *lo, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                m9_walk_node(ast, module, *hi, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
                m9_walk_node(ast, module, *body, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            ExprKind::TypeApply { base, .. } => {
                m9_walk_node(ast, module, *base, in_defer, resolutions, mono_infos, calls, bails, defer_calls, refs);
            }
            _ => {}
        },
        _ => {}
    }
}
