impl Sema {
    pub(crate) fn contract_result_ty(&self, ret: &Ty) -> Ty {
        match ret.strip_refined() {
            Ty::ErrorUnion(ok, _) => (**ok).clone(),
            Ty::Optional(inner) => (**inner).clone(),
            _ => ret.clone(),
        }
    }

    pub(crate) fn contract_error_ty(&self, ret: &Ty) -> Option<Ty> {
        match ret.strip_refined() {
            Ty::ErrorUnion(_, err) => Some((**err).clone()),
            _ => None,
        }
    }

    pub(crate) fn collect_ref_params_ctx(&self, ctx: &FnCtx) -> HashSet<LocalId> {
        let mut out = HashSet::new();
        for sc in &ctx.scopes {
            for &lid in sc.values() {
                if let Some(info) = self.locals.get(lid.0 as usize) {
                    if matches!(info.ty.strip_refined(), Ty::Ref { .. }) {
                        out.insert(lid);
                    }
                }
            }
        }
        out
    }

    fn phase_word(phase: ContractPhase) -> &'static str {
        match phase {
            ContractPhase::Requires => "requires",
            ContractPhase::Ensures => "ensures",
            ContractPhase::EnsuresErr => "ensures_err",
            ContractPhase::LoopInvariant => "invariant",
            ContractPhase::LoopDecreases => "decreases",
            ContractPhase::Refinement => "refinement",
        }
    }

    pub(crate) fn check_refinements(&mut self) {
        let infos = self.refinements.clone();
        for info in infos {
            let saved_scope = std::mem::replace(
                &mut self.generic_scope,
                info.generic_scope.iter().cloned().collect(),
            );
            let mut ctx = FnCtx::new(info.module, NodeId(0), Ty::Unit);
            ctx.type_fragment = true;
            ctx.contract = Some(ContractCtx {
                phase: ContractPhase::Refinement,
                clause: info.pred,
                ref_params: HashSet::new(),
                err_ty: None,
                in_old: false,
                suppress_deref: false,
            });
            ctx.scopes.push(HashMap::new());
            ctx.scopes.last_mut().unwrap().insert(info.var_name.clone(), info.bound_local);
            for (name, lid) in &info.extra_locals {
                if let Some(sc) = ctx.scopes.first_mut() {
                    sc.entry(name.clone()).or_insert(*lid);
                }
            }
            let ty = self.check_expr(&mut ctx, info.pred, Some(Ty::Bool));
            let ty = self.finalize_pub(info.module, info.pred, &ty);
            if !matches!(ty.strip_refined(), Ty::Bool | Ty::Error | Ty::Never) {
                let sp = self.span_of(info.module, info.pred);
                self.err(
                    "E0804",
                    format!(
                        "refinement predicate must have type `bool`, found `{}`",
                        self.ty_str(&ty)
                    ),
                    sp,
                );
            }
            let mut visiting = HashSet::new();
            let mut reported = false;
            self.validate_fragment_expr(
                info.module,
                info.pred,
                false,
                "refinement predicate is outside the decidable fragment",
                &mut visiting,
                &mut reported,
            );
            self.generic_scope = saved_scope;
        }
    }

    pub(crate) fn check_fn_contracts(
        &mut self,
        def_id: DefId,
        module: usize,
        fn_node: NodeId,
        params: &[ParamInfo],
        ret: &Ty,
        purity: Purity,
    ) {
        let decl = match self.loaded.modules[module].ast.kind(fn_node).clone() {
            NodeKind::Fn(f) => f,
            _ => return,
        };
        let mut ref_params = HashSet::new();
        for p in params {
            if matches!(p.ty.strip_refined(), Ty::Ref { .. }) {
                ref_params.insert(p.local);
            }
        }
        let _result_ty = self.contract_result_ty(ret);
        let err_ty = self.contract_error_ty(ret).or_else(|| {
            match ret.strip_refined() {
                // Optional null exits are error exits with no payload; `_`
                // clauses are allowed and `err` denotes the null/unit payload.
                Ty::Optional(_) => Some(Ty::Unit),
                Ty::ErrorUnion(..) | Ty::Unit | Ty::Never | Ty::Error => None,
                other => Some(other.clone()),
            }
        });
        let ret_label = format!("returns `{}`", self.ty_str(ret));
        let ret_span = decl.ret.map(|r| self.loaded.modules[module].ast.span(r));
        let err_hint = match err_ty.as_ref() {
            Some(t) => self.ty_str(t),
            None => "the error type".to_string(),
        };

        // Validate ensures_err targets against the function's error type.
        let mut skip_clauses: HashSet<usize> = HashSet::new();
        for (ci, clause) in decl.contracts.iter().enumerate() {
            if clause.kind != ContractKind::EnsuresErr {
                continue;
            }
            let target_text = match &clause.target {
                None | Some(ErrorTarget::Any) => "_".to_string(),
                Some(ErrorTarget::Named { qual, variant, .. }) => {
                    let q = qual.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("::");
                    match variant {
                        Some(v) => format!("{}.{}", q, v.text),
                        None => q,
                    }
                }
            };
            let target_span = match &clause.target {
                Some(ErrorTarget::Named { span, .. }) => clause.keyword_span.merge(*span),
                _ => clause.keyword_span,
            };
            let mut bad: Option<String> = None;
            match &clause.target {
                None | Some(ErrorTarget::Any) => {
                    if err_ty.is_none() {
                        bad = Some(format!(
                            "`{}` does not match this function's error type",
                            target_text
                        ));
                    }
                }
                Some(ErrorTarget::Named { qual, variant, span }) => {
                    let Some(et) = err_ty.clone() else {
                        bad = Some(format!(
                            "`{}` does not match this function's error type",
                            target_text
                        ));
                        // Emit after the match below.
                        skip_clauses.insert(ci);
                        if let Some(label_msg) = bad {
                            let mut d = levy_diag::Diagnostic::error(
                                "E0811",
                                format!(
                                    "`ensures_err {}` does not match this function's error type",
                                    target_text
                                ),
                                target_span,
                            )
                            .primary_label(target_span, label_msg)
                            .help(format!("use an existing variant, the error type `{}`, or `_` (§12.1)", err_hint));
                            if let Some(rsp) = ret_span {
                                d = d.label(rsp, ret_label.clone());
                            }
                            self.diagnostics.push(d);
                        }
                        continue;
                    };
                    match et.strip_refined().clone() {
                        Ty::Enum { def: edef, .. } => {
                            if let DefKind::Enum(einfo) = self.def_clone(edef).kind {
                                // `qual` is the `::`-separated error type path;
                                // the enum variant is parsed separately after `.`.
                                let found = match self.lookup_path_item(module, qual, *span, false) {
                                    Some(ScopeItem::Def(d)) => Some(d),
                                    _ => None,
                                };
                                let target_enum = found;
                                let target_variant = variant.as_ref().map(|v| v.text.clone());
                                match target_enum {
                                    Some(ted) if ted == edef => {
                                        if let Some(vname) = target_variant {
                                            if !einfo.variants.iter().any(|v| v.name == vname) {
                                                bad = Some(format!(
                                                    "`{}` has no variant `{}`",
                                                    einfo.name, vname
                                                ));
                                            }
                                        }
                                    }
                                    Some(ted) => {
                                        let tname = self.defs[ted.0 as usize].name.clone();
                                        bad = Some(format!(
                                            "`{}` is a different error type; this function returns `{}`",
                                            tname, einfo.name
                                        ));
                                    }
                                    None => {
                                        if target_variant.is_some() {
                                            bad = Some(format!(
                                                "`{}` is not a variant of `{}`",
                                                target_text, einfo.name
                                            ));
                                        } else {
                                            bad = Some(format!(
                                                "`{}` does not name the error type `{}`",
                                                target_text, einfo.name
                                            ));
                                        }
                                    }
                                }
                            } else {
                                bad = Some(format!(
                                    "`{}` does not match this function's error type",
                                    target_text
                                ));
                            }
                        }
                        _ => {
                            bad = Some(format!("this function returns `{}`", self.ty_str(ret)));
                        }
                    }
                }
            }
            if let Some(label_msg) = bad {
                skip_clauses.insert(ci);
                let mut d = levy_diag::Diagnostic::error(
                    "E0811",
                    format!(
                        "`ensures_err {}` does not match this function's error type",
                        target_text
                    ),
                    target_span,
                )
                .primary_label(target_span, label_msg)
                .help(format!("use an existing variant, the error type `{}`, or `_` (§12.1)", err_hint));
                if let Some(rsp) = ret_span {
                    d = d.label(rsp, ret_label.clone());
                }
                self.diagnostics.push(d);
            }
        }

        // Type-check each contract clause.
        for (ci, clause) in decl.contracts.iter().enumerate() {
            if skip_clauses.contains(&ci) {
                continue;
            }
            let phase = match clause.kind {
                ContractKind::Requires => ContractPhase::Requires,
                ContractKind::Ensures => ContractPhase::Ensures,
                ContractKind::EnsuresErr => ContractPhase::EnsuresErr,
            };
            let mut ctx = FnCtx::new(module, fn_node, ret.clone());
            ctx.purity = purity;
            ctx.self_def = Some(def_id);
            ctx.contract = Some(ContractCtx {
                phase,
                clause: clause.expr,
                ref_params: ref_params.clone(),
                err_ty: err_ty.clone(),
                in_old: false,
                suppress_deref: false,
            });
            for p in params {
                ctx.scopes[0].insert(p.name.clone(), p.local);
            }
            let ty = self.check_expr(&mut ctx, clause.expr, Some(Ty::Bool));
            let ty = self.finalize_pub(module, clause.expr, &ty);
            if !matches!(ty, Ty::Bool | Ty::Error | Ty::IntLit | Ty::Never) {
                let sp = self.span_of(module, clause.expr);
                self.err_pub(
                    "E0301",
                    format!(
                        "`{}` clause must have type `bool`, found `{}`",
                        Self::phase_word(phase),
                        self.ty_str(&ty)
                    ),
                    sp,
                );
            }
        }
    }

    pub(crate) fn check_loop_contracts(
        &mut self,
        ctx: &mut FnCtx,
        contracts: &[LoopContract],
        span: Span,
    ) {
        let inv_count = contracts.iter().filter(|c| c.kind == LoopContractKind::Invariant).count();
        let dec_indices: Vec<usize> = contracts
            .iter()
            .enumerate()
            .filter(|(_, c)| c.kind == LoopContractKind::Decreases)
            .map(|(i, _)| i)
            .collect();
        if inv_count > 0 && dec_indices.is_empty() {
            let d = levy_diag::Diagnostic::error(
                "E0803",
                "loop has `invariant` but no `decreases` clause",
                span,
            )
            .primary_label(span, "loop with invariant requires a termination measure")
            .help("add `decreases n - i` after the last `invariant` (§12.2)");
            self.diagnostics.push(d);
        }
        if dec_indices.len() > 1 {
            let sp = contracts[dec_indices[1]].keyword_span;
            let d = levy_diag::Diagnostic::error(
                "E0803",
                "loop must declare exactly one `decreases` clause",
                sp,
            )
            .primary_label(sp, "second `decreases` clause");
            self.diagnostics.push(d);
        }
        let ref_params = self.collect_ref_params_ctx(ctx);
        let module = ctx.module;
        let fn_node = ctx.fn_node;
        let ret = ctx.ret.clone();
        let saved_contract = ctx.contract.clone();
        let saved_purity = ctx.purity;
        for clause in contracts {
            let phase = if clause.kind == LoopContractKind::Invariant {
                ContractPhase::LoopInvariant
            } else {
                ContractPhase::LoopDecreases
            };
            ctx.contract = Some(ContractCtx {
                phase,
                clause: clause.expr,
                ref_params: ref_params.clone(),
                err_ty: self.contract_error_ty(&ret),
                in_old: false,
                suppress_deref: false,
            });
            if phase == ContractPhase::LoopInvariant {
                let ty = self.check_expr(ctx, clause.expr, Some(Ty::Bool));
                let ty = self.finalize_pub(module, clause.expr, &ty);
                self.require_bool(ctx, clause.expr, &ty, "loop `invariant`");
            } else {
                let ty = self.check_expr(ctx, clause.expr, None);
                let ty = self.finalize_pub(module, clause.expr, &ty);
                if !ty.is_int() && !ty.is_error() && !matches!(ty, Ty::IntLit) {
                    let sp = self.span_of(module, clause.expr);
                    let text = self.source_text_for(module, clause.expr);
                    let d = levy_diag::Diagnostic::error(
                        "E0810",
                        format!(
                            "`decreases` expression must have an integer type, found `{}`",
                            self.ty_str(&ty)
                        ),
                        sp,
                    )
                    .primary_label(
                        sp,
                        format!("`{}: {}`", text.trim(), self.ty_str(&ty)),
                    )
                    .help("provide a non-negative integer measure, e.g. `decreases n - i` (§12.2)");
                    self.diagnostics.push(d);
                }
            }
        }
        ctx.contract = saved_contract;
        ctx.purity = saved_purity;
        let _ = saved_purity;
        let _ = (module, fn_node);
    }

    fn mark_fragment_bad(&mut self, span: Span, reason: &'static str) {
        if self.fragment_bad_span.is_none() {
            self.fragment_bad_span = Some(span);
        }
        if self.fragment_bad_reason.is_none() {
            self.fragment_bad_reason = Some(reason);
        }
    }

    /// Validate a refinement predicate / spec body against the v1 decidable
    /// fragment (§12.5.1). Reports at most one E0804 per checked expression.
    fn validate_fragment_expr(
        &mut self,
        module: usize,
        node: NodeId,
        allow_quantifier: bool,
        msg: &'static str,
        visiting: &mut HashSet<DefId>,
        reported: &mut bool,
    ) -> bool {
        if *reported {
            return false;
        }
        let ast = self.loaded.modules[module].ast.clone();
        self.fragment_bad_span = None;
        self.fragment_bad_reason = None;
        let ok = self.fragment_node_ok(module, node, allow_quantifier, visiting, reported);
        if !ok {
            if !*reported {
                let sp = self.fragment_bad_span.take().unwrap_or_else(|| ast.span(node));
                let d = if msg.starts_with("refinement") {
                    let label = self
                        .fragment_bad_reason
                        .take()
                        .unwrap_or("call is not to a `pure`/`spec` function in the fragment");
                    levy_diag::Diagnostic::error("E0804", msg, sp)
                        .primary_label(sp, label)
                        .note("allowed: integer arithmetic, comparisons, boolean logic, `len`, `sizeof`, and non-recursive `pure`/`spec` calls (§12.5.1)")
                        .help("mark the helper `spec fn` and restrict it to the fragment, or move the check into a `requires` clause")
                } else {
                    levy_diag::Diagnostic::error("E0804", msg, sp)
                        .primary_label(sp, "outside the decidable fragment")
                };
                self.diagnostics.push(d);
                *reported = true;
            }
            return false;
        }
        true
    }

    fn fragment_node_ok(
        &mut self,
        module: usize,
        node: NodeId,
        allow_quantifier: bool,
        visiting: &mut HashSet<DefId>,
        reported: &mut bool,
    ) -> bool {
        let ast = self.loaded.modules[module].ast.clone();
        let kind = ast.kind(node).clone();
        match kind {
            NodeKind::Expr(e) => match e {
                ExprKind::Error => false,
                ExprKind::IntLit { .. } | ExprKind::BoolLit(_) => true,
                ExprKind::Path { .. } => {
                    match self.module_infos[module].resolutions.get(node.0 as usize).copied() {
                        Some(Resolution::Local(_)) => true,
                        Some(Resolution::None) => {
                            let ok = !self.expr_ty(module, node).is_error();
                            if !ok { self.mark_fragment_bad(ast.span(node), "name is not in scope in this predicate"); }
                            ok
                        }
                        Some(Resolution::Def(def)) => {
                            let ok = matches!(
                                self.defs.get(def.0 as usize).map(|d| &d.kind),
                                Some(DefKind::Global(g)) if g.kind == BindingKind::Const
                            );
                            if !ok {
                                self.mark_fragment_bad(ast.span(node), "expression is outside the decidable fragment");
                            }
                            ok
                        }
                        Some(Resolution::ResultValue)
                        | Some(Resolution::ErrValue) => {
                            self.mark_fragment_bad(ast.span(node), "`result`/`err` are not allowed in the type-level decidable fragment");
                            false
                        }
                        Some(Resolution::Old) => {
                            self.mark_fragment_bad(ast.span(node), "`old(...)` is not allowed in the type-level decidable fragment");
                            false
                        }
                        Some(Resolution::ContractRefDeref(_)) => {
                            self.mark_fragment_bad(ast.span(node), "reference dereference is not allowed in the type-level decidable fragment");
                            false
                        }
                        _ => {
                            self.mark_fragment_bad(ast.span(node), "expression is outside the decidable fragment");
                            false
                        }
                    }
                }
                ExprKind::Unary { op, expr } => {
                    if !matches!(op, UnaryOp::Neg | UnaryOp::Not) {
                        self.mark_fragment_bad(ast.span(node), "operator is not allowed in the type-level decidable fragment");
                        return false;
                    }
                    self.fragment_node_ok(module, expr, allow_quantifier, visiting, reported)
                }
                ExprKind::Binary { op, lhs, rhs, .. } => {
                    if !matches!(
                        op,
                        BinOp::Add
                            | BinOp::Sub
                            | BinOp::Mul
                            | BinOp::Div
                            | BinOp::Rem
                            | BinOp::Shl
                            | BinOp::Shr
                            | BinOp::Lt
                            | BinOp::Le
                            | BinOp::Gt
                            | BinOp::Ge
                            | BinOp::Eq
                            | BinOp::Ne
                            | BinOp::And
                            | BinOp::Or
                    ) {
                        self.mark_fragment_bad(ast.span(node), "operator is not allowed in the type-level decidable fragment");
                        return false;
                    }
                    let left = self.expr_ty(module, lhs);
                    let right = self.expr_ty(module, rhs);
                    if ![left, right].iter().all(|t| matches!(t.strip_refined(), Ty::Bool | Ty::Int(_) | Ty::IntLit | Ty::Error)) {
                        self.mark_fragment_bad(ast.span(node), "only integer and boolean operands are allowed in the type-level fragment");
                        return false;
                    }
                    if !self.fragment_node_ok(module, lhs, allow_quantifier, visiting, reported) {
                        return false;
                    }
                    if !self.fragment_node_ok(module, rhs, allow_quantifier, visiting, reported) {
                        return false;
                    }
                    if matches!(op, BinOp::Div | BinOp::Rem) {
                        let lhs_ty = self.expr_ty(module, lhs);
                        let ok_den = matches!(
                            self.frag_analyze_const(module, rhs, Some(&lhs_ty)),
                            Ok(FragAnalysis { atom: Some(FragAtom::Int(cv)), .. }) if cv.has_param() || cv.eval().is_some_and(|v| v != 0)
                        );
                        if !ok_den {
                            if self.fragment_bad_span.is_none() {
                                self.fragment_bad_span = Some(ast.span(node));
                            }
                            self.fragment_bad_reason = Some("denominator is not a compile-time non-zero constant");
                            return false;
                        }
                    }
                    if matches!(op, BinOp::Mul | BinOp::Shl | BinOp::Shr) {
                        let is_const = |an: Result<FragAnalysis, FragError>| {
                            matches!(an, Ok(FragAnalysis { atom: Some(FragAtom::Int(_)), .. }))
                        };
                        let lhs_const = is_const(self.frag_analyze_const(module, lhs, None));
                        let rhs_const = is_const(self.frag_analyze_const(module, rhs, None));
                        let linear = if op == BinOp::Mul {
                            lhs_const || rhs_const
                        } else {
                            rhs_const
                        };
                        if !linear {
                            if self.fragment_bad_span.is_none() {
                                self.fragment_bad_span = Some(ast.span(node));
                            }
                            self.fragment_bad_reason = Some("nonlinear arithmetic is not allowed in the decidable fragment");
                            return false;
                        }
                    }
                    true
                }
                ExprKind::Field { base, name } => {
                    if name.text != "len" {
                        self.mark_fragment_bad(ast.span(node), "only `.len` field access is allowed in the type-level decidable fragment");
                        return false;
                    }
                    let base_ty = self.module_infos[module]
                        .node_types
                        .get(base.0 as usize)
                        .cloned()
                        .unwrap_or(Ty::Error);
                    if !matches!(
                        base_ty.deref_for_access().strip_refined(),
                        Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. }
                    ) {
                        self.mark_fragment_bad(
                            ast.span(node),
                            "only `.len` on arrays and slices is allowed in the type-level decidable fragment",
                        );
                        return false;
                    }
                    self.fragment_node_ok(module, base, allow_quantifier, visiting, reported)
                }
                ExprKind::Call { callee, args } => {
                    let res = self.module_infos[module]
                        .resolutions
                        .get(callee.0 as usize)
                        .copied()
                        .unwrap_or(Resolution::None);
                    // `len(x)` special form (no user function/local named `len`).
                    if res == Resolution::None {
                        if let ExprKind::Path { qual, .. } = ast.expr(callee) {
                            if qual.len() == 1
                                && matches!(qual[0].text.as_str(), "min" | "max")
                            {
                                if args.len() != 2 {
                                    self.mark_fragment_bad(
                                        ast.span(node),
                                        "`min`/`max` expect exactly two integer arguments",
                                    );
                                    return false;
                                }
                                for a in args {
                                    if !self.fragment_node_ok(
                                        module,
                                        a,
                                        allow_quantifier,
                                        visiting,
                                        reported,
                                    ) {
                                        return false;
                                    }
                                }
                                return true;
                            }
                            if qual.len() == 1 && qual[0].text == "len" {
                                if args.len() != 1 {
                                    self.mark_fragment_bad(
                                        ast.span(node),
                                        "`len` expects exactly one array or slice argument",
                                    );
                                    return false;
                                }
                                let arg_ty = self.module_infos[module]
                                    .node_types
                                    .get(args[0].0 as usize)
                                    .cloned()
                                    .unwrap_or(Ty::Error);
                                if !matches!(
                                    arg_ty.deref_for_access().strip_refined(),
                                    Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. }
                                ) {
                                    self.mark_fragment_bad(
                                        ast.span(node),
                                        "`len` expects an array or slice argument",
                                    );
                                    return false;
                                }
                                return self.fragment_node_ok(
                                    module,
                                    args[0],
                                    allow_quantifier,
                                    visiting,
                                    reported,
                                );
                            }
                            if qual.len() == 1 && qual[0].text == "old" {
                                self.mark_fragment_bad(ast.span(node), "`old(...)` is not allowed in the type-level decidable fragment");
                                return false;
                            }
                        }
                    }
                    let Resolution::Def(def_id) = res else {
                        if self.fragment_bad_span.is_none() {
                            self.fragment_bad_span = Some(ast.span(node));
                        }
                        return false;
                    };
                    let d = self.def_clone(def_id);
                    let DefKind::Fn(f) = &d.kind else {
                        if self.fragment_bad_span.is_none() {
                            self.fragment_bad_span = Some(ast.span(node));
                        }
                        return false;
                    };
                    if !matches!(f.purity, Purity::Pure | Purity::Spec) || f.is_recursive {
                        if self.fragment_bad_span.is_none() {
                            self.fragment_bad_span = Some(ast.span(node));
                        }
                        return false;
                    }
                    if !d.generics.is_empty() {
                        self.mark_fragment_bad(
                            ast.span(node),
                            "generic calls are not allowed in the type-level decidable fragment",
                        );
                        return false;
                    }
                    if let Some(body) = f.body {
                        if f.purity == Purity::Spec || f.purity == Purity::Pure {
                            if visiting.contains(&def_id) {
                                if self.fragment_bad_span.is_none() {
                                    self.fragment_bad_span = Some(ast.span(node));
                                }
                                return false;
                            }
                            visiting.insert(def_id);
                            let body_ok = self.fragment_fn_body_ok(d.module, body, visiting, reported);
                            visiting.remove(&def_id);
                            if !body_ok {
                                self.fragment_bad_span = Some(ast.span(node));
                                return false;
                            }
                        }
                        let _ = body;
                    } else {
                        self.mark_fragment_bad(ast.span(node), "call is not to a `pure`/`spec` function in the fragment");
                        return false;
                    }
                    for a in args {
                        if !self.fragment_node_ok(module, a, allow_quantifier, visiting, reported) {
                            return false;
                        }
                    }
                    true
                }
                ExprKind::Builtin(b) => match b {
                    Builtin::Sizeof(ty_node) => {
                        let ty = self.module_infos[module]
                            .node_types
                            .get(ty_node.0 as usize)
                            .cloned()
                            .unwrap_or(Ty::Error);
                        if !matches!(ty, Ty::Error) && self.ty_is_fixed(&ty) {
                            true
                        } else {
                            if self.fragment_bad_span.is_none() {
                                self.fragment_bad_span = Some(ast.span(node));
                            }
                            self.fragment_bad_reason = Some("`sizeof` requires a fixed type");
                            false
                        }
                    }
                    _ => {
                        self.mark_fragment_bad(ast.span(node), "builtin is not allowed in the type-level decidable fragment");
                        false
                    }
                },
                ExprKind::Quant { .. } => {
                    // Quantifiers are legal in general contracts but not in the
                    // type-level fragment / spec fn bodies.
                    if !allow_quantifier {
                        self.mark_fragment_bad(
                            ast.span(node),
                            "quantifiers are not allowed in the type-level decidable fragment",
                        );
                    }
                    allow_quantifier
                }
                _ => {
                    self.mark_fragment_bad(ast.span(node), "expression is outside the decidable fragment");
                    false
                }
            },
            NodeKind::Stmt(_) => {
                self.mark_fragment_bad(ast.span(node), "statement is outside the decidable fragment");
                false
            }
            _ => {
                self.mark_fragment_bad(ast.span(node), "expression is outside the decidable fragment");
                false
            }
        }
    }

    fn fragment_fn_body_ok(
        &mut self,
        module: usize,
        body: NodeId,
        visiting: &mut HashSet<DefId>,
        reported: &mut bool,
    ) -> bool {
        let ast = self.loaded.modules[module].ast.clone();
        let Some(b) = ast.block(body).cloned() else { return false };
        if b.tail.is_some() {
            // Treat a tail expression as the final result.
        }
        for sid in &b.stmts {
            match ast.kind(*sid).clone() {
                NodeKind::Stmt(StmtKind::Let { kind, init, pat, .. }) => {
                    let simple_pat = match ast.kind(pat) {
                        NodeKind::Pattern(PatternKind::Wildcard) => true,
                        NodeKind::Pattern(PatternKind::Path { qual, variant: None, sub }) => {
                            qual.len() == 1 && matches!(sub, PatternSub::None)
                        }
                        _ => false,
                    };
                    if kind == BindingKind::Var || !simple_pat {
                        self.mark_fragment_bad(ast.span(*sid), "bindings in the decidable fragment must be simple `let`s");
                        return false;
                    }
                    let Some(i) = init else {
                        self.mark_fragment_bad(ast.span(*sid), "uninitialized `let` is outside the decidable fragment");
                        return false;
                    };
                    if !self.fragment_node_ok(module, i, false, visiting, reported) {
                        return false;
                    }
                }
                NodeKind::Stmt(StmtKind::Expr { expr, .. }) => match ast.expr(expr).clone() {
                    ExprKind::Return(Some(e)) => {
                        if !self.fragment_node_ok(module, e, false, visiting, reported) {
                            return false;
                        }
                    }
                    _ => return false,
                },
                _ => return false,
            }
        }
        if let Some(t) = b.tail {
            if !self.fragment_node_ok(module, t, false, visiting, reported) {
                return false;
            }
        }
        true
    }

    pub(crate) fn validate_all_spec_bodies(&mut self) {
        let mut targets = Vec::new();
        let count = self.defs.len();
        for i in 0..count {
            let module = self.defs[i].module;
            if let DefKind::Fn(f) = &self.defs[i].kind {
                if f.purity == Purity::Spec {
                    if let Some(body) = f.body {
                        targets.push((DefId(i as u32), module, body));
                    }
                }
            }
        }
        for (def_id, module, body) in targets {
            self.with_def_generics(def_id, |s| {
                s.validate_spec_fn_body(module, body);
            });
        }
    }

    pub(crate) fn validate_spec_fn_body(
        &mut self,
        module: usize,
        body: NodeId,
    ) {
        let ast = self.loaded.modules[module].ast.clone();
        let Some(b) = ast.block(body).cloned() else { return };
        let mut reported = false;
        let mut bad_stmt_span: Option<Span> = None;
        for (idx, sid) in b.stmts.iter().enumerate() {
            match ast.kind(*sid).clone() {
                NodeKind::Stmt(StmtKind::Let { kind, init, ty, pat, .. }) => {
                    let simple_pat = match ast.kind(pat) {
                        NodeKind::Pattern(PatternKind::Wildcard) => true,
                        NodeKind::Pattern(PatternKind::Path { qual, variant: None, sub }) => {
                            qual.len() == 1 && matches!(sub, PatternSub::None)
                        }
                        _ => false,
                    };
                    if kind == BindingKind::Var || init.is_none() || !simple_pat {
                        bad_stmt_span = Some(ast.span(*sid));
                        break;
                    }
                    let _ = ty;
                }
                NodeKind::Stmt(StmtKind::Expr { expr, .. }) => match ast.expr(expr).clone() {
                    ExprKind::Return(Some(_)) if idx + 1 == b.stmts.len() && b.tail.is_none() => {}
                    _ => {
                        bad_stmt_span = Some(ast.span(*sid));
                        break;
                    }
                },
                _ => {
                    bad_stmt_span = Some(ast.span(*sid));
                    break;
                }
            }
        }
        if let Some(sp) = bad_stmt_span {
            self.err(
                "E0804",
                "`spec fn` body is outside the decidable fragment",
                sp,
            );
            return;
        }
        let mut visiting = HashSet::new();
        visiting.insert(DefId(u32::MAX));
        if let Some(t) = b.tail {
            self.validate_fragment_expr(
                module,
                t,
                false,
                "`spec fn` body is outside the decidable fragment",
                &mut visiting,
                &mut reported,
            );
        }
        for sid in &b.stmts {
            match ast.kind(*sid).clone() {
                NodeKind::Stmt(StmtKind::Let { init: Some(i), .. }) => {
                    self.validate_fragment_expr(
                        module,
                        i,
                        false,
                        "`spec fn` body is outside the decidable fragment",
                        &mut visiting,
                        &mut reported,
                    );
                }
                NodeKind::Stmt(StmtKind::Expr { expr, .. }) => {
                    if let ExprKind::Return(Some(e)) = ast.expr(expr).clone() {
                        self.validate_fragment_expr(
                            module,
                            e,
                            false,
                            "`spec fn` body is outside the decidable fragment",
                            &mut visiting,
                            &mut reported,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn check_contract_error_rules(&mut self) {
        use std::collections::HashMap;
        struct Info {
            calls: Vec<DefId>,
            ret_calls: Vec<DefId>,
            ret_null: bool,
            direct_err: bool,
            direct_bail: bool,
            ensures: bool,
            has_ensures_err: bool,
            signature_span: Span,
            ensures_span: Option<Span>,
        }
        let count = self.defs.len();
        let mut infos: HashMap<DefId, Info> = HashMap::new();
        let mut fn_bodies: Vec<(DefId, usize, NodeId)> = Vec::new();
        for i in 0..count {
            let def_id = DefId(i as u32);
            if !self.defs[i].generics.is_empty() {
                continue;
            }
            let module = self.defs[i].module;
            let node = self.defs[i].node;
            let DefKind::Fn(f) = self.defs[i].kind.clone() else { continue };
            if f.body.is_none() {
                continue;
            }
            let decl = match self.loaded.modules[module].ast.kind(node) {
                NodeKind::Fn(d) => d.clone(),
                _ => continue,
            };
            let mut info = Info {
                calls: Vec::new(),
                ret_calls: Vec::new(),
                ret_null: false,
                direct_err: false,
                direct_bail: false,
                ensures: false,
                has_ensures_err: false,
                signature_span: f.signature_span,
                ensures_span: None,
            };
            for c in &decl.contracts {
                match c.kind {
                    ContractKind::Ensures => {
                        info.ensures = true;
                        if info.ensures_span.is_none() { info.ensures_span = Some(self.loaded.modules[module].ast.span(c.expr)); }
                    }
                    ContractKind::EnsuresErr => info.has_ensures_err = true,
                    _ => {}
                }
            }
            infos.insert(def_id, info);
            if let Some(body) = f.body {
                fn_bodies.push((def_id, module, body));
            }
        }
        fn collect_ret_exit(
            ast: &Ast,
            module: usize,
            node: NodeId,
            resolutions: &[Resolution],
            calls: &mut Vec<DefId>,
            ret_null: &mut bool,
        ) {
            let _ = module;
            match ast.kind(node) {
                NodeKind::Block(b) => {
                    if let Some(t) = b.tail {
                        collect_ret_exit(ast, module, t, resolutions, calls, ret_null);
                    }
                }
                NodeKind::Expr(ex) => match ex {
                    ExprKind::NullLit => *ret_null = true,
                    ExprKind::Call { callee, .. } => {
                        if let Some(Resolution::Def(d)) =
                            resolutions.get(callee.0 as usize).copied()
                        {
                            calls.push(d);
                        }
                    }
                    ExprKind::Return(Some(e)) => {
                        collect_ret_exit(ast, module, *e, resolutions, calls, ret_null);
                    }
                    ExprKind::If { then_block, else_branch, .. } => {
                        collect_ret_exit(ast, module, *then_block, resolutions, calls, ret_null);
                        if let Some(e) = else_branch {
                            collect_ret_exit(ast, module, *e, resolutions, calls, ret_null);
                        }
                    }
                    ExprKind::Match { arms, .. } => {
                        for &a in arms {
                            if let NodeKind::MatchArm(arm) = ast.kind(a) {
                                collect_ret_exit(ast, module, arm.body, resolutions, calls, ret_null);
                            }
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        fn walk(
            ast: &Ast,
            module: usize,
            node: NodeId,
            resolutions: &[Resolution],
            calls: &mut Vec<DefId>,
            direct_err: &mut bool,
            direct_bail: &mut bool,
        ) {
            match ast.kind(node) {
                NodeKind::Block(b) => {
                    for s in &b.stmts {
                        walk(ast, module, *s, resolutions, calls, direct_err, direct_bail);
                    }
                    if let Some(t) = b.tail {
                        walk(ast, module, t, resolutions, calls, direct_err, direct_bail);
                    }
                }
                NodeKind::Stmt(st) => match st {
                    StmtKind::Let { init, .. } => {
                        if let Some(i) = init {
                            walk(ast, module, *i, resolutions, calls, direct_err, direct_bail);
                        }
                    }
                    StmtKind::Assign { lhs, rhs, .. } => {
                        walk(ast, module, *lhs, resolutions, calls, direct_err, direct_bail);
                        walk(ast, module, *rhs, resolutions, calls, direct_err, direct_bail);
                    }
                    StmtKind::Expr { expr, .. } => walk(ast, module, *expr, resolutions, calls, direct_err, direct_bail),
                    StmtKind::Defer { body, .. } => walk(ast, module, *body, resolutions, calls, direct_err, direct_bail),
                    StmtKind::Guard { kind, .. } => match kind {
                        GuardKind::Let { expr, else_block, .. } => {
                            walk(ast, module, *expr, resolutions, calls, direct_err, direct_bail);
                            walk(ast, module, *else_block, resolutions, calls, direct_err, direct_bail);
                        }
                        GuardKind::Expr { cond, else_block, .. } => {
                            walk(ast, module, *cond, resolutions, calls, direct_err, direct_bail);
                            if let Some(e) = else_block {
                                walk(ast, module, *e, resolutions, calls, direct_err, direct_bail);
                            }
                        }
                    },
                    StmtKind::Assert { cond, .. } => walk(ast, module, *cond, resolutions, calls, direct_err, direct_bail),
                },
                NodeKind::Expr(ex) => match ex {
                    ExprKind::Try(e) | ExprKind::Bang(e) => {
                        if matches!(ex, ExprKind::Try(_)) {
                            *direct_err = true;
                        }
                        walk(ast, module, *e, resolutions, calls, direct_err, direct_bail);
                    }
                    ExprKind::Bail { expr, .. } => {
                        *direct_err = true;
                        *direct_bail = true;
                        walk(ast, module, *expr, resolutions, calls, direct_err, direct_bail);
                    }
                    ExprKind::Call { callee, args } => {
                        match resolutions.get(callee.0 as usize).copied() {
                            Some(Resolution::Def(d)) => calls.push(d),
                            Some(Resolution::Builtin(BuiltinKind::Err)) => *direct_err = true,
                            Some(Resolution::Builtin(BuiltinKind::Ok)) => {}
                            _ => {}
                        }
                        walk(ast, module, *callee, resolutions, calls, direct_err, direct_bail);
                        for a in args {
                            walk(ast, module, *a, resolutions, calls, direct_err, direct_bail);
                        }
                    }
                    ExprKind::Unary { expr, .. } | ExprKind::Cast { expr, .. } => {
                        walk(ast, module, *expr, resolutions, calls, direct_err, direct_bail)
                    }
                    ExprKind::Binary { lhs, rhs, .. } => {
                        walk(ast, module, *lhs, resolutions, calls, direct_err, direct_bail);
                        walk(ast, module, *rhs, resolutions, calls, direct_err, direct_bail);
                    }
                    ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
                        walk(ast, module, *base, resolutions, calls, direct_err, direct_bail)
                    }
                    ExprKind::Index { base, index } => {
                        walk(ast, module, *base, resolutions, calls, direct_err, direct_bail);
                        walk(ast, module, *index, resolutions, calls, direct_err, direct_bail);
                    }
                    ExprKind::Slice { base, lo, hi, .. } => {
                        walk(ast, module, *base, resolutions, calls, direct_err, direct_bail);
                        if let Some(l) = lo {
                            walk(ast, module, *l, resolutions, calls, direct_err, direct_bail);
                        }
                        if let Some(h) = hi {
                            walk(ast, module, *h, resolutions, calls, direct_err, direct_bail);
                        }
                    }
                    ExprKind::If { cond, then_block, else_branch, .. } => {
                        walk(ast, module, *cond, resolutions, calls, direct_err, direct_bail);
                        walk(ast, module, *then_block, resolutions, calls, direct_err, direct_bail);
                        if let Some(e) = else_branch {
                            walk(ast, module, *e, resolutions, calls, direct_err, direct_bail);
                        }
                    }
                    ExprKind::Match { scrut, arms } => {
                        walk(ast, module, *scrut, resolutions, calls, direct_err, direct_bail);
                        for a in arms {
                            if let NodeKind::MatchArm(arm) = ast.kind(*a) {
                                if let Some(g) = arm.guard {
                                    walk(ast, module, g, resolutions, calls, direct_err, direct_bail);
                                }
                                walk(ast, module, arm.body, resolutions, calls, direct_err, direct_bail);
                            }
                        }
                    }
                    ExprKind::While { cond, body, .. } => {
                        walk(ast, module, *cond, resolutions, calls, direct_err, direct_bail);
                        walk(ast, module, *body, resolutions, calls, direct_err, direct_bail);
                    }
                    ExprKind::For { iter, range_end, body, .. } => {
                        walk(ast, module, *iter, resolutions, calls, direct_err, direct_bail);
                        if let Some((e, _)) = range_end {
                            walk(ast, module, *e, resolutions, calls, direct_err, direct_bail);
                        }
                        walk(ast, module, *body, resolutions, calls, direct_err, direct_bail);
                    }
                    ExprKind::Loop { body } | ExprKind::Block(body) | ExprKind::Closure { body, .. } => {
                        walk(ast, module, *body, resolutions, calls, direct_err, direct_bail);
                    }
                    ExprKind::Return(e) => {
                        if let Some(i) = e {
                            if matches!(ast.expr(*i), ExprKind::NullLit) {
                                *direct_err = true;
                            }
                            walk(ast, module, *i, resolutions, calls, direct_err, direct_bail);
                        }
                    }
                    ExprKind::Break(e) => {
                        if let Some(i) = e {
                            walk(ast, module, *i, resolutions, calls, direct_err, direct_bail);
                        }
                    }
                    ExprKind::Tuple(es) => {
                        for e in es {
                            walk(ast, module, *e, resolutions, calls, direct_err, direct_bail);
                        }
                    }
                    ExprKind::ArrayLit(ArrayElems::List(es)) => {
                        for e in es {
                            walk(ast, module, *e, resolutions, calls, direct_err, direct_bail);
                        }
                    }
                    ExprKind::ArrayLit(ArrayElems::Repeat(v, c)) => {
                        walk(ast, module, *v, resolutions, calls, direct_err, direct_bail);
                        walk(ast, module, *c, resolutions, calls, direct_err, direct_bail);
                    }
                    ExprKind::StructLit { fields, .. } => {
                        for f in fields {
                            if let NodeKind::FieldInit(fi) = ast.kind(*f) {
                                walk(ast, module, fi.value, resolutions, calls, direct_err, direct_bail);
                            }
                        }
                    }
                    ExprKind::Quant { lo, hi, body, .. } => {
                        walk(ast, module, *lo, resolutions, calls, direct_err, direct_bail);
                        walk(ast, module, *hi, resolutions, calls, direct_err, direct_bail);
                        walk(ast, module, *body, resolutions, calls, direct_err, direct_bail);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        for (fid, module, body) in &fn_bodies {
            let ast = self.loaded.modules[*module].ast.clone();
            let mut calls = Vec::new();
            let mut direct = false;
            let mut direct_bail = false;
            walk(
                &ast,
                *module,
                *body,
                &self.module_infos[*module].resolutions,
                &mut calls,
                &mut direct,
                &mut direct_bail,
            );
            let mut ret_calls = Vec::new();
            let mut ret_null = false;
            // Explicit `return e;` statements can exit with an error value.
            fn find_returns(
                ast: &Ast,
                module: usize,
                node: NodeId,
                resolutions: &[Resolution],
                ret_calls: &mut Vec<DefId>,
                ret_null: &mut bool,
            ) {
                match ast.kind(node) {
                    NodeKind::Block(b) => {
                        for &s in &b.stmts {
                            find_returns(ast, module, s, resolutions, ret_calls, ret_null);
                        }
                        if let Some(t) = b.tail {
                            find_returns(ast, module, t, resolutions, ret_calls, ret_null);
                        }
                    }
                    NodeKind::Stmt(st) => match st {
                        StmtKind::Let { init, .. } => {
                            if let Some(i) = init {
                                find_returns(ast, module, *i, resolutions, ret_calls, ret_null);
                            }
                        }
                        StmtKind::Assign { lhs, rhs, .. } => {
                            find_returns(ast, module, *lhs, resolutions, ret_calls, ret_null);
                            find_returns(ast, module, *rhs, resolutions, ret_calls, ret_null);
                        }
                        StmtKind::Expr { expr, .. } => {
                            find_returns(ast, module, *expr, resolutions, ret_calls, ret_null)
                        }
                        StmtKind::Defer { body, .. } => {
                            find_returns(ast, module, *body, resolutions, ret_calls, ret_null)
                        }
                        StmtKind::Guard { kind, .. } => match kind {
                            GuardKind::Let { expr, else_block, .. } => {
                                find_returns(ast, module, *expr, resolutions, ret_calls, ret_null);
                                find_returns(ast, module, *else_block, resolutions, ret_calls, ret_null);
                            }
                            GuardKind::Expr { cond, else_block, .. } => {
                                find_returns(ast, module, *cond, resolutions, ret_calls, ret_null);
                                if let Some(e) = else_block {
                                    find_returns(ast, module, *e, resolutions, ret_calls, ret_null);
                                }
                            }
                        },
                        StmtKind::Assert { cond, .. } => {
                            find_returns(ast, module, *cond, resolutions, ret_calls, ret_null)
                        }
                    },
                    NodeKind::Expr(ex) => match ex {
                        ExprKind::Return(Some(e)) => {
                            collect_ret_exit(ast, module, *e, resolutions, ret_calls, ret_null);
                            find_returns(ast, module, *e, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::If { cond, then_block, else_branch, .. } => {
                            find_returns(ast, module, *cond, resolutions, ret_calls, ret_null);
                            find_returns(ast, module, *then_block, resolutions, ret_calls, ret_null);
                            if let Some(e) = else_branch {
                                find_returns(ast, module, *e, resolutions, ret_calls, ret_null);
                            }
                        }
                        ExprKind::Match { scrut, arms } => {
                            find_returns(ast, module, *scrut, resolutions, ret_calls, ret_null);
                            for &a in arms {
                                if let NodeKind::MatchArm(arm) = ast.kind(a) {
                                    if let Some(g) = arm.guard {
                                        find_returns(ast, module, g, resolutions, ret_calls, ret_null);
                                    }
                                    find_returns(ast, module, arm.body, resolutions, ret_calls, ret_null);
                                }
                            }
                        }
                        ExprKind::While { cond, body, .. } => {
                            find_returns(ast, module, *cond, resolutions, ret_calls, ret_null);
                            find_returns(ast, module, *body, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::For { iter, range_end, body, .. } => {
                            find_returns(ast, module, *iter, resolutions, ret_calls, ret_null);
                            if let Some((e, _)) = range_end {
                                find_returns(ast, module, *e, resolutions, ret_calls, ret_null);
                            }
                            find_returns(ast, module, *body, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::Loop { body } | ExprKind::Block(body) | ExprKind::Closure { body, .. } => {
                            find_returns(ast, module, *body, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::Binary { lhs, rhs, .. } => {
                            find_returns(ast, module, *lhs, resolutions, ret_calls, ret_null);
                            find_returns(ast, module, *rhs, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::Unary { expr, .. } | ExprKind::Cast { expr, .. } => {
                            find_returns(ast, module, *expr, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::Call { callee, args } => {
                            find_returns(ast, module, *callee, resolutions, ret_calls, ret_null);
                            for &a in args {
                                find_returns(ast, module, a, resolutions, ret_calls, ret_null);
                            }
                        }
                        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
                            find_returns(ast, module, *base, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::Index { base, index } => {
                            find_returns(ast, module, *base, resolutions, ret_calls, ret_null);
                            find_returns(ast, module, *index, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::Slice { base, lo, hi, .. } => {
                            find_returns(ast, module, *base, resolutions, ret_calls, ret_null);
                            if let Some(l) = lo {
                                find_returns(ast, module, *l, resolutions, ret_calls, ret_null);
                            }
                            if let Some(h) = hi {
                                find_returns(ast, module, *h, resolutions, ret_calls, ret_null);
                            }
                        }
                        ExprKind::Tuple(es) => {
                            for &e in es {
                                find_returns(ast, module, e, resolutions, ret_calls, ret_null);
                            }
                        }
                        ExprKind::ArrayLit(ArrayElems::List(es)) => {
                            for &e in es {
                                find_returns(ast, module, e, resolutions, ret_calls, ret_null);
                            }
                        }
                        ExprKind::ArrayLit(ArrayElems::Repeat(v, c)) => {
                            find_returns(ast, module, *v, resolutions, ret_calls, ret_null);
                            find_returns(ast, module, *c, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::StructLit { fields, .. } => {
                            for &f in fields {
                                if let NodeKind::FieldInit(fi) = ast.kind(f) {
                                    find_returns(ast, module, fi.value, resolutions, ret_calls, ret_null);
                                }
                            }
                        }
                        ExprKind::Try(e) | ExprKind::Bang(e) => {
                            find_returns(ast, module, *e, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::Bail { expr, .. } => {
                            find_returns(ast, module, *expr, resolutions, ret_calls, ret_null);
                        }
                        ExprKind::Quant { lo, hi, body, .. } => {
                            find_returns(ast, module, *lo, resolutions, ret_calls, ret_null);
                            find_returns(ast, module, *hi, resolutions, ret_calls, ret_null);
                            find_returns(ast, module, *body, resolutions, ret_calls, ret_null);
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            find_returns(
                &ast,
                *module,
                *body,
                &self.module_infos[*module].resolutions,
                &mut ret_calls,
                &mut ret_null,
            );
            // The function body's tail expression is an implicit return.
            if let Some(b) = ast.block(*body) {
                if let Some(t) = b.tail {
                    collect_ret_exit(
                        &ast,
                        *module,
                        t,
                        &self.module_infos[*module].resolutions,
                        &mut ret_calls,
                        &mut ret_null,
                    );
                }
            }
            if let Some(info) = infos.get_mut(fid) {
                info.calls.extend(calls);
                info.ret_calls.extend(ret_calls);
                info.ret_null |= ret_null;
                info.direct_err |= direct;
                info.direct_bail |= direct_bail;
            }
        }
        let ret_errs: HashMap<DefId, bool> = infos
            .keys()
            .filter_map(|fid| match &self.defs[fid.0 as usize].kind {
                DefKind::Fn(f) => Some((
                    *fid,
                    matches!(f.ret.strip_refined(), Ty::ErrorUnion(..) | Ty::Optional(_)),
                )),
                _ => None,
            })
            .collect();
        // `may_bail`: this function (or a callee) can perform `bail ... to`,
        // unwinding every frame on the stack up to the target.
        let mut may_bail: HashSet<DefId> = HashSet::new();
        for (fid, info) in &infos {
            if info.direct_bail {
                may_bail.insert(*fid);
            }
        }
        loop {
            let mut changed = false;
            for (fid, info) in &infos {
                if may_bail.contains(fid) {
                    continue;
                }
                if info.calls.iter().any(|c| may_bail.contains(c)) {
                    may_bail.insert(*fid);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // `may_err`: this function can exit with an error value (normal Err/null
        // return, `?`, a returned/forwarded error-union call, or a bail unwind).
        let mut may_err: HashSet<DefId> = HashSet::new();
        for (fid, info) in &infos {
            let ret_err = ret_errs.get(fid).copied().unwrap_or(false);
            if (ret_err && (info.direct_err || info.ret_null))
                || info.direct_bail
                || info.calls.iter().any(|c| may_bail.contains(c))
            {
                may_err.insert(*fid);
            }
        }
        loop {
            let mut changed = false;
            for (fid, info) in &infos {
                if may_err.contains(fid) {
                    continue;
                }
                if info.ret_calls.iter().any(|c| may_err.contains(c)) {
                    may_err.insert(*fid);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (fid, _, _) in &fn_bodies {
            let info = &infos[fid];
            if info.ensures && !info.has_ensures_err && may_err.contains(fid) {
                let sp = info.signature_span;
                let ensures_span = info.ensures_span.unwrap_or(sp);
                let mut help = "add `ensures_err _ => true`".to_string();
                if let DefKind::Fn(f) = &self.defs[fid.0 as usize].kind {
                    if let Ty::ErrorUnion(_, err) = f.ret.strip_refined() {
                        if let Ty::Enum { def, .. } = err.strip_refined() {
                            if let DefKind::Enum(e) = &self.defs[def.0 as usize].kind {
                                if let Some(v) = e.variants.first() {
                                    help = format!("add e.g. `ensures_err {}.{} => true` or `ensures_err _ => true`", e.name, v.name);
                                }
                            }
                        }
                    }
                }
                let d = levy_diag::Diagnostic::error(
                    "E0807",
                    "function with `ensures` can exit with an error but has no `ensures_err`",
                    sp,
                )
                .primary_label(sp, "returns `Err` and declares `ensures`")
                .label(ensures_span, "add `ensures_err _ => ...` or a specific error clause")
                .note("any `ensures` function that can return `Err`, use `?`, or `bail ... to` must state its error postcondition (§6.2 rule 3)")
                .help(help);
                self.diagnostics.push(d);
            }
        }
    }
    pub(crate) fn source_text_for(&self, module: usize, node: NodeId) -> String {
        let span = self.loaded.modules[module].ast.span(node);
        let src = &self.loaded.modules[module].source_text;
        let start = (span.start as usize).min(src.len());
        let end = (span.end as usize).min(src.len()).max(start);
        src[start..end].to_string()
    }

    pub(crate) fn maybe_contract_special_path(
        &mut self,
        ctx: &mut FnCtx,
        node: NodeId,
        qual: &[Name],
        span: Span,
    ) -> Option<Ty> {
        let Some(cc) = ctx.contract.clone() else {
            return None;
        };
        if qual.len() != 1 {
            return None;
        }
        let name = qual[0].text.as_str();
        if name == "result" {
            let ty = self.contract_result_ty(&ctx.ret);
            if cc.in_old {
                let d = levy_diag::Diagnostic::error(
                    "E0802",
                    "`old(...)` argument may not reference `result` or `err`",
                    span,
                )
                .primary_label(span, "`result` cannot be snapshotted");
                self.diagnostics.push(d);
            }
            if cc.phase == ContractPhase::Ensures {
                self.set_expr_res(ctx.module, node, Resolution::ResultValue);
                self.set_expr_ty(ctx.module, node, ty.clone());
                return Some(ty);
            }
            let pw = Self::phase_clause_word(cc.phase);
            let label = if cc.phase == ContractPhase::EnsuresErr {
                "only bound in `ensures`"
            } else {
                "only bound in `ensures`/`ensures_err`"
            };
            let d = levy_diag::Diagnostic::error(
                "E0805",
                format!("`result` is not available in a `{}` clause", pw),
                span,
            )
            .primary_label(span, label)
            .note("`result` is the normal return value; use a parameter in preconditions")
            .help("`err` is bound only in `ensures_err`; `result` only in `ensures` (§12.1, [CS-5])");
            self.diagnostics.push(d);
            self.set_expr_res(ctx.module, node, Resolution::ResultValue);
            self.set_expr_ty(ctx.module, node, ty.clone());
            return Some(ty);
        }
        if name == "err" {
            let ty = cc.err_ty.clone().unwrap_or(Ty::Error);
            if cc.in_old {
                let d = levy_diag::Diagnostic::error(
                    "E0802",
                    "`old(...)` argument may not reference `result` or `err`",
                    span,
                )
                .primary_label(span, "`err` cannot be snapshotted");
                self.diagnostics.push(d);
            }
            if cc.phase == ContractPhase::EnsuresErr {
                self.set_expr_res(ctx.module, node, Resolution::ErrValue);
                self.set_expr_ty(ctx.module, node, ty.clone());
                return Some(ty);
            }
            let pw = Self::phase_clause_word(cc.phase);
            let d = levy_diag::Diagnostic::error(
                "E0805",
                format!("`err` is not available in a `{}` clause", pw),
                span,
            )
            .primary_label(span, "only bound in `ensures_err`")
            .note("`err` is the error value; use it only in an `ensures_err` clause")
            .help("`err` is bound only in `ensures_err`; `result` only in `ensures` (§12.1, [CS-5])");
            self.diagnostics.push(d);
            self.set_expr_res(ctx.module, node, Resolution::ErrValue);
            self.set_expr_ty(ctx.module, node, ty.clone());
            return Some(ty);
        }
        if name == "old" {
            if !matches!(cc.phase, ContractPhase::Ensures | ContractPhase::EnsuresErr) {
                let d = levy_diag::Diagnostic::error(
                    "E0802",
                    "`old(...)` may only appear in an `ensures` or `ensures_err` clause",
                    span,
                )
                .primary_label(span, "snapshot operator outside a postcondition")
                .help("refer to the current value directly outside a postcondition");
                self.diagnostics.push(d);
            }
            self.set_expr_res(ctx.module, node, Resolution::Old);
        }
        None
    }

    pub(crate) fn phase_clause_word(phase: ContractPhase) -> &'static str {
        match phase {
            ContractPhase::Requires => "requires",
            ContractPhase::Ensures => "ensures",
            ContractPhase::EnsuresErr => "ensures_err",
            ContractPhase::LoopInvariant => "invariant",
            ContractPhase::LoopDecreases => "decreases",
            ContractPhase::Refinement => "refinement",
        }
    }

    pub(crate) fn check_old_call(
        &mut self,
        ctx: &mut FnCtx,
        node: NodeId,
        callee: NodeId,
        args: &[NodeId],
        span: Span,
    ) -> Ty {
        let module = ctx.module;
        self.set_expr_res(module, callee, Resolution::Old);
        if args.len() != 1 {
            self.err_pub("E1006", "`old` expects 1 argument", span);
        }
        let cc = ctx.contract.clone();
        let in_post = cc.as_ref().map(|c| matches!(c.phase, ContractPhase::Ensures | ContractPhase::EnsuresErr)).unwrap_or(false);
        if !in_post {
            let mut help = "refer to the current value directly outside a postcondition".to_string();
            if let (Some(c), [arg]) = (&cc, args) {
                if c.phase == ContractPhase::Requires {
                    let clause = self.span_of(module, c.clause);
                    let src = &self.loaded.modules[module].source_text;
                    let before = &src[clause.start as usize..span.start as usize];
                    let after = &src[span.end as usize..clause.end as usize];
                    let value = self.source_text_for(module, *arg);
                    help = format!("capture the value in a local before the function, or use `requires {before}{value}{after}`");
                }
            }
            let d = levy_diag::Diagnostic::error(
                "E0802",
                "`old(...)` may only appear in an `ensures` or `ensures_err` clause",
                span,
            )
            .primary_label(span, "snapshot operator outside a postcondition")
            .help(help);
            self.diagnostics.push(d);
        }
        let nested = cc.as_ref().map(|c| c.in_old).unwrap_or(false);
        if nested {
            let d = levy_diag::Diagnostic::error(
                "E0802",
                "`old(...)` may not be nested",
                span,
            )
            .primary_label(span, "nested snapshot");
            self.diagnostics.push(d);
        }
        let saved_contract = ctx.contract.clone();
        if let Some(c) = ctx.contract.as_mut() {
            c.in_old = true;
        }
        let ty = if let Some(&a) = args.first() {
            let t = self.check_expr(ctx, a, None);
            self.finalize_pub(module, a, &t)
        } else {
            Ty::Error
        };
        ctx.contract = saved_contract;
        self.set_expr_ty(module, node, ty.clone());
        ty
    }

    pub(crate) fn check_function_call_purity(
        &mut self,
        ctx: &FnCtx,
        name: &str,
        callee_purity: Purity,
        span: Span,
    ) {
        if ctx.type_fragment || ctx.spec_body {
            return;
        }
        if ctx.contract.is_some() {
            if callee_purity == Purity::Ordinary {
                let d = levy_diag::Diagnostic::error(
                    "E0801",
                    format!("contract expression calls impure function `{}`", name),
                    span,
                )
                .primary_label(span, "not marked `pure` or `spec`")
                .note("contracts must be pure; only `pure fn` and `spec fn` calls are allowed (§12.1)")
                .help("mark the callee `pure` if it has no side effects, or move the call into the body");
                self.diagnostics.push(d);
            }
            return;
        }
        if ctx.spec_body {
            return;
        }
        if ctx.in_assert {
            if callee_purity == Purity::Spec {
                self.emit_spec_runtime_call(name, span);
            } else if callee_purity == Purity::Ordinary {
                let d = levy_diag::Diagnostic::error(
                    "E0801",
                    format!("`assert` expression calls impure function `{}`", name),
                    span,
                )
                .primary_label(span, "not marked `pure`")
                .note("assert expressions must be pure")
                .help("mark the callee `pure` if it has no side effects");
                self.diagnostics.push(d);
            }
            return;
        }
        match ctx.purity {
            Purity::Ordinary => {
                if callee_purity == Purity::Spec {
                    self.emit_spec_runtime_call(name, span);
                }
            }
            Purity::Pure => match callee_purity {
                Purity::Spec => self.emit_spec_runtime_call(name, span),
                Purity::Ordinary => {
                    let d = levy_diag::Diagnostic::error(
                        "E0808",
                        format!("`pure fn` cannot call impure function `{}`", name),
                        span,
                    )
                    .primary_label(span, "call is not allowed in `pure`/`spec` code")
                    .help("mark the callee `pure` if it has no side effects, or keep `pure fn` side-effect free (§12.3)");
                    self.diagnostics.push(d);
                }
                Purity::Pure => {}
            },
            Purity::Spec => {}
        }
    }

    pub(crate) fn emit_spec_runtime_call(&mut self, name: &str, span: Span) {
        let d = levy_diag::Diagnostic::error(
            "E0806",
            format!("`spec fn` `{}` cannot be called from runtime code", name),
            span,
        )
        .primary_label(span, "contract-only function")
        .note("`spec fn` bodies are erased from the binary; use a `pure fn` for runtime checks (§12.3)");
        self.diagnostics.push(d);
    }

    fn root_local_of_node(&self, ctx: &FnCtx, node: NodeId) -> Option<(LocalId, bool)> {
        let ast = &self.loaded.modules[ctx.module].ast;
        match ast.expr(node) {
            ExprKind::Path { qual, .. } if qual.len() == 1 => {
                let lid = ctx.lookup_local(&qual[0].text)?;
                let ty = self.local_info(lid).ty.clone();
                let is_ref = matches!(ty.strip_refined(), Ty::Ref { .. });
                Some((lid, is_ref))
            }
            ExprKind::Field { base, .. }
            | ExprKind::TupleIndex { base, .. }
            | ExprKind::Index { base, .. }
            | ExprKind::Slice { base, .. } => {
                let base_ty = self.module_infos[ctx.module]
                    .node_types
                    .get(base.0 as usize)
                    .cloned()
                    .unwrap_or(Ty::Error);
                let base_ref = matches!(base_ty.strip_refined(), Ty::Ref { .. });
                let mut r = self.root_local_of_node(ctx, *base)?;
                r.1 = r.1 || base_ref;
                Some(r)
            }
            ExprKind::Unary { op: UnaryOp::Deref, expr } => {
                let ety = self.module_infos[ctx.module]
                    .node_types
                    .get(expr.0 as usize)
                    .cloned()
                    .unwrap_or(Ty::Error);
                let mut r = self.root_local_of_node(ctx, *expr).unwrap_or((LocalId(u32::MAX), false));
                if matches!(ety.strip_refined(), Ty::Ref { .. }) {
                    r.1 = true;
                }
                if r.0 == LocalId(u32::MAX) { None } else { Some(r) }
            }
            _ => None,
        }
    }

    fn root_global_var_name(&self, ctx: &FnCtx, node: NodeId) -> Option<String> {
        let module = ctx.module;
        let ast = &self.loaded.modules[module].ast;
        match ast.expr(node) {
            ExprKind::Path { qual, .. } => {
                if let Resolution::Def(def) = self.module_infos[module]
                    .resolutions
                    .get(node.0 as usize)
                    .copied()
                    .unwrap_or(Resolution::None)
                {
                    if let DefKind::Global(g) = self.def_clone(def).kind {
                        if g.kind == BindingKind::Var {
                            return Some(g.name);
                        }
                    }
                }
                let _ = qual;
                None
            }
            ExprKind::Field { base, .. }
            | ExprKind::TupleIndex { base, .. }
            | ExprKind::Index { base, .. }
            | ExprKind::Unary { op: UnaryOp::Deref, expr: base }
            | ExprKind::Slice { base, .. } => self.root_global_var_name(ctx, *base),
            _ => None,
        }
    }

    fn is_param_local(&self, ctx: &FnCtx, lid: LocalId) -> bool {
        ctx.scopes.first().map(|s| s.values().any(|x| *x == lid)).unwrap_or(false)
    }

    pub(crate) fn check_mutation_purity(
        &mut self,
        ctx: &FnCtx,
        target_node: NodeId,
        span: Span,
        method_name: Option<&str>,
    ) -> bool {
        let in_contract = ctx.contract.is_some();
        let in_assert = ctx.in_assert;
        let is_pure = ctx.purity == Purity::Pure;
        if !in_contract && !in_assert && !is_pure {
            return false;
        }
        if in_contract {
            let d = levy_diag::Diagnostic::error(
                "E0808",
                "contract expression cannot mutate state",
                span,
            )
            .primary_label(span, "mutation is not allowed in contract expressions")
            .help("contract expressions must be pure; move the mutation into the function body (§12.1)");
            self.diagnostics.push(d);
            return true;
        }
        if in_assert {
            let d = levy_diag::Diagnostic::error(
                "E0808",
                "`assert` expression cannot mutate state",
                span,
            )
            .primary_label(span, "mutation is not allowed in an `assert` expression")
            .help("assert expressions must be pure");
            self.diagnostics.push(d);
            return true;
        }
        // pure fn: local mutations are allowed; reference/global mutations are not.
        if let Some(gname) = self.root_global_var_name(ctx, target_node) {
            let msg = format!("`pure fn` cannot write to global variable `{}`", gname);
            self.emit_pure_mutation_diag(ctx, msg, span);
            return true;
        }
        let info = self.root_local_of_node(ctx, target_node);
        if let Some((lid, is_ref)) = info {
            let mut mutated_ref = is_ref;
            if let Some(m) = method_name {
                let ty = self.local_info(lid).ty.clone();
                if matches!(ty.strip_refined(), Ty::Ref { .. }) {
                    mutated_ref = true;
                }
                let _ = m;
            }
            if mutated_ref {
                let name = self.local_info(lid).name.clone();
                let param = self.is_param_local(ctx, lid);
                let msg = if param {
                    format!("`pure fn` cannot mutate through `&T` parameter `{}`", name)
                } else {
                    format!("`pure fn` cannot mutate through reference `{}`", name)
                };
                self.emit_pure_mutation_diag(ctx, msg, span);
                return true;
            }
        }
        // Mutation through explicit dereference of a reference-typed expression.
        let ast = &self.loaded.modules[ctx.module].ast;
        if let ExprKind::Unary { op: UnaryOp::Deref, expr } = ast.expr(target_node) {
            let ety = self.module_infos[ctx.module]
                .node_types
                .get(expr.0 as usize)
                .cloned()
                .unwrap_or(Ty::Error);
            if matches!(ety.strip_refined(), Ty::Ref { .. }) {
                self.emit_pure_mutation_diag(
                    ctx,
                    "`pure fn` cannot mutate through a reference".to_string(),
                    span,
                );
                return true;
            }
        }
        false
    }

    fn emit_pure_mutation_diag(&mut self, ctx: &FnCtx, msg: String, span: Span) {
        let mut d = levy_diag::Diagnostic::error("E0808", msg, span)
            .primary_label(span, "mutation is not allowed in `pure`/`spec` code");
        if let NodeKind::Fn(f) = self.loaded.modules[ctx.module].ast.kind(ctx.fn_node) {
            d = d.label(f.name.span, "declared `pure` here");
            d = d.help(format!(
                "make `{}` an ordinary `fn`, or keep `pure fn` side-effect free (§12.3)",
                f.name.text
            ));
        } else {
            d = d.help("make the function an ordinary `fn`, or keep `pure fn` side-effect free (§12.3)");
        }
        self.diagnostics.push(d);
    }

    pub(crate) fn check_contract_jump_purity(&mut self, ctx: &FnCtx, what: &str, span: Span) {
        if ctx.contract.is_some() || ctx.in_assert {
            let d = levy_diag::Diagnostic::error(
                "E0808",
                format!("{} is not allowed in a pure expression", what),
                span,
            )
            .primary_label(span, "not allowed in contract/assert expressions")
            .help("contract and assert expressions must be pure and cannot transfer control (§12.1)");
            self.diagnostics.push(d);
        }
        if ctx.purity == Purity::Pure && what.starts_with("`bail") {
            let d = levy_diag::Diagnostic::error(
                "E0808",
                "`pure fn` cannot use `bail ... to`",
                span,
            )
            .primary_label(span, "`bail` is not allowed in `pure`/`spec` code")
            .help("make the function an ordinary `fn`, or return an error value instead (§12.3)");
            self.diagnostics.push(d);
        }
    }

    // ------------------------------------------------------------------
    // `pure fn` escaping-allocation / escaping-local-reference analysis
    // ------------------------------------------------------------------

    pub(crate) fn check_pure_fn_escapes(
        &mut self,
        module: usize,
        fn_node: NodeId,
        body: NodeId,
        params: &[ParamInfo],
    ) {
        let param_ids: HashSet<LocalId> = params.iter().map(|p| p.local).collect();
        let mut tainted: HashSet<LocalId> = HashSet::new();
        // Any local (not a parameter binding, whose storage is caller-owned)
        // whose own type owns dynamic storage (a resizable/frozen array,
        // Pool/Queue, or aggregate containing one) is an allocation rooted in
        // this call frame.
        for (idx, info) in self.locals.iter().enumerate() {
            let lid = LocalId(idx as u32);
            if info.fn_node == Some(fn_node)
                && !param_ids.contains(&lid)
                && self.ty_owns_dynamic(&info.ty, 0)
            {
                tainted.insert(lid);
            }
        }
        let ast = self.loaded.modules[module].ast.clone();
        // Fixpoint taint propagation through local bindings and assignments.
        for _ in 0..64 {
            let before = tainted.len();
            let mut walker = PureEscapeTaint {
                sema: self,
                module,
                fn_node,
                ast: &ast,
                tainted: &mut tainted,
            };
            walker.scan_node(body);
            if tainted.len() == before {
                break;
            }
        }
        // Second pass: diagnose escaping allocations/references at returns.
        let mut checker = PureEscapeCheck {
            sema: self,
            module,
            fn_node,
            ast: &ast,
            tainted: &tainted,
        };
        checker.scan_node(body);
        if let Some(b) = ast.block(body) {
            if let Some(tail) = b.tail {
                checker.check_return_value(tail);
            }
        }
    }

    fn ty_owns_dynamic(&self, ty: &Ty, depth: usize) -> bool {
        if depth > 12 {
            return false;
        }
        match ty.strip_refined() {
            Ty::ArraySeq { elem, kind } => match kind {
                SeqKindTy::Bounded(Some(_)) => self.ty_owns_dynamic(elem, depth + 1),
                SeqKindTy::Frozen
                | SeqKindTy::Grow
                | SeqKindTy::GrowShrink
                | SeqKindTy::Bounded(None) => true,
            },
            Ty::Array { elem, .. } => self.ty_owns_dynamic(elem, depth + 1),
            Ty::Tuple(elems) => elems.iter().any(|t| self.ty_owns_dynamic(t, depth + 1)),
            Ty::Optional(inner) => self.ty_owns_dynamic(inner, depth + 1),
            Ty::ErrorUnion(a, b) => {
                self.ty_owns_dynamic(a, depth + 1) || self.ty_owns_dynamic(b, depth + 1)
            }
            Ty::Pool(_) | Ty::Queue(_) => true,
            Ty::Struct { def, args } => match self.defs.get(def.0 as usize).map(|d| d.kind.clone()) {
                Some(DefKind::Struct(info)) => {
                    let fs = fields_with_args(&info.fields, *def, args);
                    fs.iter().any(|f| self.ty_owns_dynamic(&f.ty, depth + 1))
                }
                _ => false,
            },
            Ty::Enum { def, args, .. } => match self.defs.get(def.0 as usize).map(|d| d.kind.clone()) {
                Some(DefKind::Enum(info)) => info.variants.iter().any(|v| match &v.kind {
                    VariantKindInfo::Unit => false,
                    VariantKindInfo::Tuple(ts) => ts.iter().any(|t| {
                        self.ty_owns_dynamic(&subst_ty(t, *def, args), depth + 1)
                    }),
                    VariantKindInfo::Struct(fs) => fs.iter().any(|f| {
                        self.ty_owns_dynamic(&subst_ty(&f.ty, *def, args), depth + 1)
                    }),
                }),
                _ => false,
            },
            Ty::Ref { .. } | Ty::Slice { .. } => false,
            _ => false,
        }
    }

    fn ty_may_carry_local(&self, ty: &Ty) -> bool {
        match ty.strip_refined() {
            Ty::Ref { .. } | Ty::Slice { .. } | Ty::CPtr | Ty::Handle(_) => true,
            _ => self.ty_owns_dynamic(ty, 0),
        }
    }

    fn pat_bindings(&self, module: usize, pat: NodeId, out: &mut Vec<(LocalId, Ty)>) {
        let ast = &self.loaded.modules[module].ast;
        let res = self.module_infos[module]
            .resolutions
            .get(pat.0 as usize)
            .copied()
            .unwrap_or(Resolution::None);
        if let Resolution::Local(lid) = res {
            if let Some(info) = self.locals.get(lid.0 as usize) {
                out.push((lid, info.ty.clone()));
            }
        }
        match ast.pattern(pat) {
            Some(PatternKind::Tuple(es)) => {
                for e in es {
                    self.pat_bindings(module, *e, out);
                }
            }
            Some(PatternKind::Path { sub, .. }) => match sub {
                PatternSub::Tuple(ps) => {
                    for p in ps {
                        self.pat_bindings(module, *p, out);
                    }
                }
                PatternSub::Struct { fields, .. } => {
                    for fp in fields {
                        if let NodeKind::FieldPat(f) = ast.kind(*fp) {
                            if let Some(p) = f.pat {
                                self.pat_bindings(module, p, out);
                            } else if let Resolution::Local(lid) = self.module_infos[module]
                                .resolutions
                                .get(fp.0 as usize)
                                .copied()
                                .unwrap_or(Resolution::None)
                            {
                                if let Some(info) = self.locals.get(lid.0 as usize) {
                                    out.push((lid, info.ty.clone()));
                                }
                            }
                        }
                    }
                }
                PatternSub::None => {}
            },
            Some(PatternKind::Or(alts)) => {
                if let Some(first) = alts.first() {
                    self.pat_bindings(module, *first, out);
                }
            }
            _ => {}
        }
    }

    fn expr_local_id(&self, module: usize, node: NodeId) -> Option<LocalId> {
        let ast = &self.loaded.modules[module].ast;
        match ast.expr(node) {
            ExprKind::Path { qual, args } if qual.len() == 1 && args.is_empty() => {
                match self.module_infos[module]
                    .resolutions
                    .get(node.0 as usize)
                    .copied()
                    .unwrap_or(Resolution::None)
                {
                    Resolution::Local(lid) => Some(lid),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn node_type(&self, module: usize, node: NodeId) -> Ty {
        self.module_infos[module]
            .node_types
            .get(node.0 as usize)
            .cloned()
            .unwrap_or(Ty::Error)
    }

    /// Root local whose storage backs a place expression, or None if the
    /// place is inside a reference (caller-owned) or not a local variable.
    fn place_storage_root(&self, module: usize, fn_node: NodeId, node: NodeId) -> Option<LocalId> {
        let ast = &self.loaded.modules[module].ast;
        match ast.expr(node) {
            ExprKind::Path { qual, args } if qual.len() == 1 && args.is_empty() => {
                let lid = self.expr_local_id(module, node)?;
                let info = self.locals.get(lid.0 as usize)?;
                if info.fn_node != Some(fn_node) {
                    return None;
                }
                if matches!(info.ty.strip_refined(), Ty::Ref { .. } | Ty::Slice { .. }) {
                    return None;
                }
                Some(lid)
            }
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } | ExprKind::Index { base, .. } => {
                let base_ty = self.node_type(module, *base);
                if matches!(base_ty.strip_refined(), Ty::Ref { .. }) {
                    return None;
                }
                self.place_storage_root(module, fn_node, *base)
            }
            ExprKind::Slice { base, .. } => {
                let base_ty = self.node_type(module, *base);
                if matches!(base_ty.strip_refined(), Ty::Ref { .. } | Ty::Slice { .. }) {
                    return None;
                }
                self.place_storage_root(module, fn_node, *base)
            }
            ExprKind::Unary { op: UnaryOp::Deref, .. } => None,
            _ => None,
        }
    }

    fn address_of_local_root(&self, module: usize, fn_node: NodeId, node: NodeId) -> Option<LocalId> {
        let ast = &self.loaded.modules[module].ast;
        match ast.expr(node) {
            ExprKind::Unary { op: UnaryOp::Deref, .. } => None,
            ExprKind::Path { qual, args } if qual.len() == 1 && args.is_empty() => {
                let lid = self.expr_local_id(module, node)?;
                let info = self.locals.get(lid.0 as usize)?;
                if info.fn_node != Some(fn_node) {
                    return None;
                }
                Some(lid)
            }
            ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. } => self.place_storage_root(module, fn_node, node),
            _ => None,
        }
    }

    fn assign_root_local(&self, module: usize, fn_node: NodeId, node: NodeId) -> Option<LocalId> {
        let ast = &self.loaded.modules[module].ast;
        match ast.expr(node) {
            ExprKind::Path { qual, args } if qual.len() == 1 && args.is_empty() => {
                let lid = self.expr_local_id(module, node)?;
                let info = self.locals.get(lid.0 as usize)?;
                if info.fn_node == Some(fn_node) { Some(lid) } else { None }
            }
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } | ExprKind::Index { base, .. } => {
                let base_ty = self.node_type(module, *base);
                if matches!(base_ty.strip_refined(), Ty::Ref { .. }) {
                    return None;
                }
                self.assign_root_local(module, fn_node, *base)
            }
            ExprKind::Unary { op: UnaryOp::Deref, .. } => None,
            _ => None,
        }
    }

    /// Best-effort provenance: returns the local whose storage or stack slot
    /// would be referenced by the value of `node`, ignoring scalar projections.
    fn expr_prov(
        &self,
        module: usize,
        fn_node: NodeId,
        node: NodeId,
        tainted: &HashSet<LocalId>,
        _params: &HashSet<LocalId>,
    ) -> Option<LocalId> {
        let ast = &self.loaded.modules[module].ast;
        let node_ty = self.node_type(module, node);
        match ast.expr(node) {
            ExprKind::Path { qual, args } if qual.len() == 1 && args.is_empty() => {
                let lid = self.expr_local_id(module, node)?;
                if tainted.contains(&lid) { Some(lid) } else { None }
            }
            ExprKind::Field { base, name } => {
                let base_ty = self.node_type(module, *base);
                if name.text == "len"
                    && matches!(
                        base_ty.strip_refined(),
                        Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Slice { .. }
                    )
                {
                    return None;
                }
                let p = self.expr_prov(module, fn_node, *base, tainted, _params)?;
                if self.ty_may_carry_local(&node_ty) {
                    Some(p)
                } else {
                    None
                }
            }
            ExprKind::TupleIndex { base, .. } => {
                let p = self.expr_prov(module, fn_node, *base, tainted, _params)?;
                if self.ty_may_carry_local(&node_ty) { Some(p) } else { None }
            }
            ExprKind::Index { base, .. } => {
                let p = self.expr_prov(module, fn_node, *base, tainted, _params)?;
                if self.ty_may_carry_local(&node_ty) { Some(p) } else { None }
            }
            ExprKind::Slice { base, .. } => {
                if let Some(r) = self.place_storage_root(module, fn_node, *base) {
                    if tainted.contains(&r) {
                        return Some(r);
                    }
                    return None;
                }
                self.expr_prov(module, fn_node, *base, tainted, _params)
            }
            ExprKind::Unary { op: UnaryOp::Deref, expr } => {
                if self.ty_may_carry_local(&node_ty) {
                    self.expr_prov(module, fn_node, *expr, tainted, _params)
                } else {
                    None
                }
            }
            ExprKind::Unary { op: UnaryOp::Addr | UnaryOp::AddrConst, expr } => {
                self.address_of_local_root(module, fn_node, *expr)
            }
            ExprKind::Unary { .. } => None,
            ExprKind::Binary { op, lhs, rhs, .. } => {
                if *op == BinOp::Coalesce && self.ty_may_carry_local(&node_ty) {
                    self.expr_prov(module, fn_node, *lhs, tainted, _params)
                        .or_else(|| self.expr_prov(module, fn_node, *rhs, tainted, _params))
                } else {
                    None
                }
            }
            ExprKind::Cast { expr, .. } => {
                if self.ty_may_carry_local(&node_ty) {
                    self.expr_prov(module, fn_node, *expr, tainted, _params)
                } else {
                    None
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for &f in fields {
                    if let NodeKind::FieldInit(fi) = ast.kind(f) {
                        if self.expr_prov(module, fn_node, fi.value, tainted, _params).is_some() {
                            return self.expr_prov(module, fn_node, fi.value, tainted, _params);
                        }
                    }
                }
                None
            }
            ExprKind::Tuple(es) => {
                for &e in es {
                    if let Some(p) = self.expr_prov(module, fn_node, e, tainted, _params) {
                        return Some(p);
                    }
                }
                None
            }
            ExprKind::ArrayLit(ArrayElems::List(es)) => {
                for &e in es {
                    if let Some(p) = self.expr_prov(module, fn_node, e, tainted, _params) {
                        return Some(p);
                    }
                }
                None
            }
            ExprKind::ArrayLit(ArrayElems::Repeat(v, _)) => {
                self.expr_prov(module, fn_node, *v, tainted, _params)
            }
            ExprKind::Call { callee, args } => {
                let builtin_ctor = match ast.expr(*callee) {
                    ExprKind::Path { qual, .. } if qual.len() == 1 => {
                        matches!(qual[0].text.as_str(), "Some" | "Ok" | "Err")
                    }
                    _ => false,
                };
                if builtin_ctor {
                    for &a in args {
                        if let Some(p) = self.expr_prov(module, fn_node, a, tainted, _params) {
                            return Some(p);
                        }
                    }
                    return None;
                }
                if self.ty_may_carry_local(&node_ty) {
                    for &a in args {
                        if let Some(p) = self.expr_prov(module, fn_node, a, tainted, _params) {
                            return Some(p);
                        }
                    }
                }
                None
            }
            ExprKind::Builtin(Builtin::Copy(e)) => {
                self.expr_prov(module, fn_node, *e, tainted, _params)
            }
            ExprKind::Try(e) | ExprKind::Bang(e) => {
                if self.ty_may_carry_local(&node_ty) {
                    self.expr_prov(module, fn_node, *e, tainted, _params)
                } else {
                    None
                }
            }
            ExprKind::Block(b) => {
                if let Some(t) = ast.block(*b).and_then(|b| b.tail) {
                    self.expr_prov(module, fn_node, t, tainted, _params)
                } else {
                    None
                }
            }
            ExprKind::If { then_block, else_branch, .. } => {
                if let Some(p) = self.expr_prov(module, fn_node, *then_block, tainted, _params) {
                    return Some(p);
                }
                if let Some(e) = else_branch {
                    return self.expr_prov(module, fn_node, *e, tainted, _params);
                }
                None
            }
            ExprKind::Match { arms, .. } => {
                for &a in arms {
                    if let NodeKind::MatchArm(arm) = ast.kind(a) {
                        if let Some(p) = self.expr_prov(module, fn_node, arm.body, tainted, _params) {
                            return Some(p);
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    pub(crate) fn check_contract_builtin_purity(&mut self, ctx: &FnCtx, name: &str, span: Span) {
        if ctx.type_fragment || ctx.spec_body {
            return;
        }
        // `str(...)` may format/allocate locally; pure functions may use it as
        // non-escaping scratch, but contracts and asserts reject allocation.
        if name == "str" && ctx.contract.is_none() && !ctx.in_assert {
            return;
        }
        if ctx.contract.is_some() {
            let d = levy_diag::Diagnostic::error(
                "E0801",
                format!("contract expression calls impure builtin `{}`", name),
                span,
            )
            .primary_label(span, "not allowed in contract expressions")
            .note("contracts must be pure; only `pure fn` and `spec fn` calls are allowed (§12.1)")
            .help("move the call into the function body");
            self.diagnostics.push(d);
        } else if ctx.in_assert {
            let d = levy_diag::Diagnostic::error(
                "E0801",
                format!("`assert` expression calls impure builtin `{}`", name),
                span,
            )
            .primary_label(span, "not allowed in an `assert` expression")
            .help("assert expressions must be pure");
            self.diagnostics.push(d);
        } else if ctx.purity == Purity::Pure {
            let d = levy_diag::Diagnostic::error(
                "E0808",
                format!("`pure fn` cannot call impure builtin `{}`", name),
                span,
            )
            .primary_label(span, "call is not allowed in `pure`/`spec` code")
            .help("make the function an ordinary `fn`, or keep `pure fn` side-effect free (§12.3)");
            self.diagnostics.push(d);
        }
    }

    pub(crate) fn check_contract_alloc_purity(&mut self, ctx: &FnCtx, what: &str, span: Span) {
        if ctx.contract.is_some() {
            let d = levy_diag::Diagnostic::error(
                "E0801",
                format!("contract expression cannot allocate ({})", what),
                span,
            )
            .primary_label(span, "allocation is not allowed in contract expressions")
            .note("contracts must be pure and allocation-free (§12.1)");
            self.diagnostics.push(d);
        } else if ctx.in_assert {
            let d = levy_diag::Diagnostic::error(
                "E0801",
                format!("`assert` expression cannot allocate ({})", what),
                span,
            )
            .primary_label(span, "allocation is not allowed in an `assert` expression")
            .note("assert expressions must be pure and allocation-free (§12.2)");
            self.diagnostics.push(d);
        }
    }

}

struct PureEscapeTaint<'a> {
    sema: &'a mut Sema,
    module: usize,
    fn_node: NodeId,
    ast: &'a levy_ast::Ast,
    tainted: &'a mut HashSet<LocalId>,
}

impl<'a> PureEscapeTaint<'a> {
    fn prov(&self, node: NodeId) -> Option<LocalId> {
        self.sema.expr_prov(
            self.module,
            self.fn_node,
            node,
            self.tainted,
            &HashSet::new(),
        )
    }

    fn maybe_taint_bindings(&mut self, pat: NodeId, prov: Option<LocalId>) {
        let mut binds = Vec::new();
        self.sema.pat_bindings(self.module, pat, &mut binds);
        for (lid, ty) in binds {
            if self.sema.ty_owns_dynamic(&ty, 0)
                || (prov.is_some() && self.sema.ty_may_carry_local(&ty))
            {
                self.tainted.insert(lid);
            }
        }
    }

    fn scan_opt(&mut self, node: Option<NodeId>) {
        if let Some(n) = node {
            self.scan_node(n);
        }
    }

    fn scan_block(&mut self, block: NodeId) {
        if let Some(b) = self.ast.block(block).cloned() {
            for s in b.stmts {
                self.scan_node(s);
            }
            if let Some(t) = b.tail {
                self.scan_node(t);
            }
        }
    }

    fn scan_node(&mut self, node: NodeId) {
        match self.ast.kind(node).clone() {
            NodeKind::Block(_) => self.scan_block(node),
            NodeKind::Stmt(st) => match st {
                StmtKind::Let { pat, init, .. } => {
                    let prov = init.and_then(|i| self.prov(i));
                    self.maybe_taint_bindings(pat, prov);
                    self.scan_opt(init);
                }
                StmtKind::Assign { lhs, op, rhs, .. } => {
                    let prov = self.prov(rhs);
                    if op == AssignOp::Eq {
                        if let Some(root) = self.sema.assign_root_local(self.module, self.fn_node, lhs) {
                            let root_ty = self
                                .sema
                                .locals
                                .get(root.0 as usize)
                                .map(|l| l.ty.clone())
                                .unwrap_or(Ty::Error);
                            if self.sema.ty_owns_dynamic(&root_ty, 0)
                                || (prov.is_some() && self.sema.ty_may_carry_local(&root_ty))
                            {
                                self.tainted.insert(root);
                            }
                        }
                    }
                    self.scan_node(lhs);
                    self.scan_node(rhs);
                }
                StmtKind::Expr { expr, .. } => self.scan_node(expr),
                StmtKind::Defer { body, .. } => self.scan_node(body),
                StmtKind::Assert { cond, .. } => self.scan_node(cond),
                StmtKind::Guard { kind, .. } => match kind {
                    GuardKind::Let { pat, expr, else_block } => {
                        let prov = self.prov(expr);
                        self.maybe_taint_bindings(pat, prov);
                        self.scan_node(expr);
                        self.scan_node(else_block);
                    }
                    GuardKind::Expr { cond, else_block, .. } => {
                        self.scan_node(cond);
                        if let Some(e) = else_block {
                            self.scan_node(e);
                        }
                    }
                },
            },
            NodeKind::Expr(ex) => match ex {
                ExprKind::If { let_pat, cond, then_block, else_branch } => {
                    self.scan_node(cond);
                    if let Some(pat) = let_pat {
                        let prov = self.prov(cond);
                        self.maybe_taint_bindings(pat, prov);
                    }
                    self.scan_block(then_block);
                    if let Some(e) = else_branch {
                        self.scan_node(e);
                    }
                }
                ExprKind::Match { scrut, arms } => {
                    self.scan_node(scrut);
                    let prov = self.prov(scrut);
                    for a in arms {
                        if let NodeKind::MatchArm(arm) = self.ast.kind(a).clone() {
                            self.maybe_taint_bindings(arm.pat, prov);
                            if let Some(g) = arm.guard {
                                self.scan_node(g);
                            }
                            self.scan_node(arm.body);
                        }
                    }
                }
                ExprKind::While { let_pat, cond, body, .. } => {
                    self.scan_node(cond);
                    if let Some(pat) = let_pat {
                        let prov = self.prov(cond);
                        self.maybe_taint_bindings(pat, prov);
                    }
                    self.scan_block(body);
                }
                ExprKind::For { iter, range_end, body, .. } => {
                    self.scan_node(iter);
                    if let Some((e, _)) = range_end {
                        self.scan_node(e);
                    }
                    self.scan_block(body);
                }
                ExprKind::Loop { body } | ExprKind::Block(body) => self.scan_block(body),
                ExprKind::Closure { .. } => {}
                ExprKind::Return(e) | ExprKind::Break(e) => {
                    if let Some(x) = e {
                        self.scan_node(x);
                    }
                }
                ExprKind::Bail { expr, .. } => self.scan_node(expr),
                ExprKind::Unary { expr, .. }
                | ExprKind::Cast { expr, .. }
                | ExprKind::Try(expr)
                | ExprKind::Bang(expr)
                | ExprKind::TypeApply { base: expr, .. } => self.scan_node(expr),
                ExprKind::Binary { lhs, rhs, .. } => {
                    self.scan_node(lhs);
                    self.scan_node(rhs);
                }
                ExprKind::Call { callee, args } => {
                    self.scan_node(callee);
                    for a in args {
                        self.scan_node(a);
                    }
                }
                ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
                    self.scan_node(base)
                }
                ExprKind::Index { base, index } => {
                    self.scan_node(base);
                    self.scan_node(index);
                }
                ExprKind::Slice { base, lo, hi, .. } => {
                    self.scan_node(base);
                    self.scan_opt(lo);
                    self.scan_opt(hi);
                }
                ExprKind::Tuple(es) => {
                    for e in es {
                        self.scan_node(e);
                    }
                }
                ExprKind::ArrayLit(ArrayElems::List(es)) => {
                    for e in es {
                        self.scan_node(e);
                    }
                }
                ExprKind::ArrayLit(ArrayElems::Repeat(v, c)) => {
                    self.scan_node(v);
                    self.scan_node(c);
                }
                ExprKind::StructLit { fields, .. } => {
                    for f in fields {
                        if let NodeKind::FieldInit(fi) = self.ast.kind(f) {
                            self.scan_node(fi.value);
                        }
                    }
                }
                ExprKind::Quant { lo, hi, body, .. } => {
                    self.scan_node(lo);
                    self.scan_node(hi);
                    self.scan_node(body);
                }
                ExprKind::Builtin(Builtin::Copy(e)) => self.scan_node(e),
                ExprKind::Builtin(Builtin::Spawn { args, .. }) => {
                    for a in args {
                        self.scan_node(a);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
}

struct PureEscapeCheck<'a> {
    sema: &'a mut Sema,
    module: usize,
    fn_node: NodeId,
    ast: &'a levy_ast::Ast,
    tainted: &'a HashSet<LocalId>,
}

impl<'a> PureEscapeCheck<'a> {
    fn prov(&self, node: NodeId) -> Option<LocalId> {
        self.sema.expr_prov(
            self.module,
            self.fn_node,
            node,
            self.tainted,
            &HashSet::new(),
        )
    }

    fn expr_owns_dynamic_escape(&self, node: NodeId) -> bool {
        let ty = self.sema.node_type(self.module, node);
        match self.ast.expr(node) {
            ExprKind::Call { callee, args } => {
                let is_str = matches!(
                    self.sema.module_infos[self.module]
                        .resolutions
                        .get(callee.0 as usize)
                        .copied()
                        .unwrap_or(Resolution::None),
                    Resolution::Builtin(BuiltinKind::Str)
                );
                if is_str {
                    return true;
                }
                match self.ast.expr(*callee) {
                    ExprKind::Path { qual, .. } if qual.len() == 1 => match qual[0].text.as_str() {
                        "Some" | "Ok" | "Err" => args
                            .iter()
                            .any(|&a| self.expr_owns_dynamic_escape(a)),
                        // A pure callee cannot itself return a fresh escaping
                        // allocation (checked at its definition); parameters or
                        // caller storage forwarded through it are tracked by
                        // provenance instead.
                        _ => false,
                    },
                    _ => false,
                }
            }
            ExprKind::Builtin(Builtin::Copy(_)) => self.sema.ty_owns_dynamic(&ty, 0),
            ExprKind::StructLit { fields, .. } => {
                if !self.sema.ty_owns_dynamic(&ty, 0) {
                    return false;
                }
                // A struct containing a dynamic field owns a fresh allocation
                // when returned if a field value itself allocates locally.
                fields.iter().any(|&f| {
                    if let NodeKind::FieldInit(fi) = self.ast.kind(f) {
                        self.expr_owns_dynamic_escape(fi.value)
                    } else {
                        false
                    }
                })
            }
            ExprKind::Tuple(es) => {
                self.sema.ty_owns_dynamic(&ty, 0)
                    && es.iter().any(|&e| self.expr_owns_dynamic_escape(e))
            }
            ExprKind::ArrayLit(_) => self.sema.ty_owns_dynamic(&ty, 0),
            ExprKind::If { then_block, else_branch, .. } => {
                self.expr_owns_dynamic_escape(*then_block)
                    || else_branch
                        .map(|e| self.expr_owns_dynamic_escape(e))
                        .unwrap_or(false)
            }
            ExprKind::Match { arms, .. } => arms.iter().any(|&a| {
                if let NodeKind::MatchArm(arm) = self.ast.kind(a) {
                    self.expr_owns_dynamic_escape(arm.body)
                } else {
                    false
                }
            }),
            ExprKind::Block(b) => self
                .ast
                .block(*b)
                .and_then(|b| b.tail)
                .map(|t| self.expr_owns_dynamic_escape(t))
                .unwrap_or(false),
            ExprKind::NullLit | ExprKind::IntLit { .. } | ExprKind::BoolLit(_)
            | ExprKind::FloatLit(_) | ExprKind::CharLit(_) | ExprKind::StrLit(_) => false,
            ExprKind::Binary { op, lhs, rhs, .. } if *op == levy_ast::BinOp::Coalesce => {
                self.expr_owns_dynamic_escape(*lhs)
                    || self.expr_owns_dynamic_escape(*rhs)
            }
            ExprKind::Path { .. }
            | ExprKind::Field { .. }
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Binary { .. } => false,
            _ => self.sema.ty_owns_dynamic(&ty, 0),
        }
    }

    fn check_return_value(&mut self, e: NodeId) {
        let prov = self.prov(e);
        let owns = self.expr_owns_dynamic_escape(e);
        if prov.is_none() && !owns {
            return;
        }
        let span = self.sema.span_of(self.module, e);
        let (msg, label) = if let Some(lid) = prov {
            let (name, ty) = self
                .sema
                .locals
                .get(lid.0 as usize)
                .map(|l| (l.name.clone(), l.ty.clone()))
                .unwrap_or_else(|| ("value".to_string(), Ty::Error));
            if self.sema.ty_owns_dynamic(&ty, 0) {
                (
                    format!("`pure fn` cannot let local allocation `{}` escape", name),
                    "allocation escapes the `pure fn` call".to_string(),
                )
            } else {
                (
                    format!("`pure fn` cannot let a reference to local `{}` escape", name),
                    "reference to local storage escapes the `pure fn` call".to_string(),
                )
            }
        } else {
            (
                "`pure fn` cannot return a non-fixed allocated value".to_string(),
                "allocation escapes the `pure fn` call".to_string(),
            )
        };
        let mut d = levy_diag::Diagnostic::error("E0808", msg, span)
            .primary_label(span, label)
            .help("keep local `[+]T` scratch inside the function, or make the function an ordinary `fn` (§12.3)");
        if let NodeKind::Fn(f) = self.ast.kind(self.fn_node) {
            d = d.label(f.name.span, "declared `pure` here");
        }
        self.sema.diagnostics.push(d);
    }

    fn scan_block(&mut self, block: NodeId) {
        if let Some(b) = self.ast.block(block).cloned() {
            for s in b.stmts {
                self.scan_node(s);
            }
            if let Some(t) = b.tail {
                self.scan_node(t);
            }
        }
    }

    fn scan_opt(&mut self, node: Option<NodeId>) {
        if let Some(n) = node {
            self.scan_node(n);
        }
    }

    fn scan_node(&mut self, node: NodeId) {
        match self.ast.kind(node).clone() {
            NodeKind::Block(_) => self.scan_block(node),
            NodeKind::Stmt(st) => match st {
                StmtKind::Let { init, .. } => self.scan_opt(init),
                StmtKind::Assign { lhs, rhs, .. } => {
                    self.scan_node(lhs);
                    self.scan_node(rhs);
                }
                StmtKind::Expr { expr, .. } => self.scan_node(expr),
                StmtKind::Defer { body, .. } => self.scan_node(body),
                StmtKind::Assert { cond, .. } => self.scan_node(cond),
                StmtKind::Guard { kind, .. } => match kind {
                    GuardKind::Let { expr, else_block, .. } => {
                        self.scan_node(expr);
                        self.scan_node(else_block);
                    }
                    GuardKind::Expr { cond, else_block, .. } => {
                        self.scan_node(cond);
                        if let Some(e) = else_block {
                            self.scan_node(e);
                        }
                    }
                },
            },
            NodeKind::Expr(ex) => match ex {
                ExprKind::Return(e) => {
                    if let Some(x) = e {
                        self.check_return_value(x);
                        self.scan_node(x);
                    }
                }
                ExprKind::If { cond, then_block, else_branch, .. } => {
                    self.scan_node(cond);
                    self.scan_block(then_block);
                    if let Some(e) = else_branch {
                        self.scan_node(e);
                    }
                }
                ExprKind::Match { scrut, arms } => {
                    self.scan_node(scrut);
                    for a in arms {
                        if let NodeKind::MatchArm(arm) = self.ast.kind(a).clone() {
                            if let Some(g) = arm.guard {
                                self.scan_node(g);
                            }
                            self.scan_node(arm.body);
                        }
                    }
                }
                ExprKind::While { cond, body, .. } => {
                    self.scan_node(cond);
                    self.scan_block(body);
                }
                ExprKind::For { iter, range_end, body, .. } => {
                    self.scan_node(iter);
                    if let Some((e, _)) = range_end {
                        self.scan_node(e);
                    }
                    self.scan_block(body);
                }
                ExprKind::Loop { body } | ExprKind::Block(body) => self.scan_block(body),
                ExprKind::Closure { .. } => {}
                ExprKind::Bail { expr, .. } => self.scan_node(expr),
                ExprKind::Break(e) => self.scan_opt(e),
                ExprKind::Unary { expr, .. }
                | ExprKind::Cast { expr, .. }
                | ExprKind::Try(expr)
                | ExprKind::Bang(expr)
                | ExprKind::TypeApply { base: expr, .. } => self.scan_node(expr),
                ExprKind::Binary { lhs, rhs, .. } => {
                    self.scan_node(lhs);
                    self.scan_node(rhs);
                }
                ExprKind::Call { callee, args } => {
                    self.scan_node(callee);
                    for a in args {
                        self.scan_node(a);
                    }
                }
                ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
                    self.scan_node(base)
                }
                ExprKind::Index { base, index } => {
                    self.scan_node(base);
                    self.scan_node(index);
                }
                ExprKind::Slice { base, lo, hi, .. } => {
                    self.scan_node(base);
                    self.scan_opt(lo);
                    self.scan_opt(hi);
                }
                ExprKind::Tuple(es) => {
                    for e in es {
                        self.scan_node(e);
                    }
                }
                ExprKind::ArrayLit(ArrayElems::List(es)) => {
                    for e in es {
                        self.scan_node(e);
                    }
                }
                ExprKind::ArrayLit(ArrayElems::Repeat(v, c)) => {
                    self.scan_node(v);
                    self.scan_node(c);
                }
                ExprKind::StructLit { fields, .. } => {
                    for f in fields {
                        if let NodeKind::FieldInit(fi) = self.ast.kind(f) {
                            self.scan_node(fi.value);
                        }
                    }
                }
                ExprKind::Quant { lo, hi, body, .. } => {
                    self.scan_node(lo);
                    self.scan_node(hi);
                    self.scan_node(body);
                }
                ExprKind::Builtin(Builtin::Copy(e)) => self.scan_node(e),
                ExprKind::Builtin(Builtin::Spawn { args, .. }) => {
                    for a in args {
                        self.scan_node(a);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
}

