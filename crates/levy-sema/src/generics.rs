impl Sema {
    // ------------------------------------------------------------------
    // M10: generic instantiation infrastructure
    // ------------------------------------------------------------------

    fn args_are_concrete(args: &[GenericArg]) -> bool {
        args.iter().all(|a| match a {
            GenericArg::Type(t) => Self::ty_is_concrete(t),
            GenericArg::Const(c) => !c.has_param() && c.eval().is_some(),
        })
    }

    fn ty_is_concrete(t: &Ty) -> bool {
        match t.strip_refined() {
            Ty::TypeParam { .. } => false,
            Ty::Ref { inner, .. } | Ty::Slice { inner, .. } | Ty::Optional(inner)
            | Ty::Handle(inner) | Ty::Pool(inner) | Ty::Queue(inner)
            | Ty::Sender(inner) | Ty::Receiver(inner) => Self::ty_is_concrete(inner),
            Ty::Array { elem, len } => Self::ty_is_concrete(elem) && !len.has_param(),
            Ty::ArraySeq { elem, kind } => {
                Self::ty_is_concrete(elem)
                    && match kind {
                        SeqKindTy::Bounded(Some(c)) => !c.has_param(),
                        _ => true,
                    }
            }
            Ty::ErrorUnion(a, b) => Self::ty_is_concrete(a) && Self::ty_is_concrete(b),
            Ty::Tuple(ts) => ts.iter().all(Self::ty_is_concrete),
            Ty::Struct { args, .. } | Ty::Enum { args, .. } => Self::args_are_concrete(args),
            Ty::Fn { params, ret } => {
                params.iter().all(Self::ty_is_concrete) && Self::ty_is_concrete(ret)
            }
            _ => true,
        }
    }

    fn mono_key(def_id: DefId, args: &[GenericArg]) -> String {
        let mut s = format!("{}:", def_id.0);
        for a in args {
            s.push('|');
            match a {
                GenericArg::Type(t) => {
                    s.push('T');
                    s.push_str(&format!("{:?}", t));
                }
                GenericArg::Const(c) => {
                    s.push('C');
                    s.push_str(&format!("{:?}", c));
                }
            }
        }
        s
    }

    fn mono_mangle(&self, base: &str, def_id: DefId, args: &[GenericArg]) -> String {
        let mut parts = vec![base.to_string()];
        for a in args {
            match a {
                GenericArg::Type(t) => parts.push(self.ty_string(t)),
                GenericArg::Const(c) => parts.push(format!("const_{}", c)),
            }
        }
        let raw = parts.join("__");
        let mut out: String = raw
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect();
        while out.contains("__") {
            out = out.replace("__", "_");
        }
        format!("{}_{}", out.trim_matches('_'), def_id.0)
    }

    fn grow_node_tables(&mut self, module: usize) {
        let n = self.loaded.modules[module].ast.nodes.len();
        let m = &mut self.module_infos[module];
        if m.node_types.len() < n {
            m.node_types.resize(n, Ty::Error);
            m.resolutions.resize(n, Resolution::None);
            m.node_generic_args.resize(n, None);
            m.node_consts.resize(n, None);
            m.node_mono_info.resize(n, None);
        }
    }

    fn set_node_generic_args(&mut self, module: usize, node: NodeId, args: Vec<GenericArg>) {
        let idx = node.0 as usize;
        if idx < self.module_infos[module].node_generic_args.len() {
            self.module_infos[module].node_generic_args[idx] = Some(args);
        }
    }

    fn set_node_mono_info(&mut self, module: usize, node: NodeId, info: MonoCallInfo) {
        let idx = node.0 as usize;
        if idx < self.module_infos[module].node_mono_info.len() {
            self.module_infos[module].node_mono_info[idx] = Some(info);
        }
    }

    // ------------------------------------------------------------------
    // Submission / specialization queue
    // ------------------------------------------------------------------

    fn queue_generic_request(
        &mut self,
        def_id: DefId,
        args: Vec<GenericArg>,
        callables: Vec<(u32, CallableArg)>,
    ) -> String {
        let mut key = Self::mono_key(def_id, &args);
        let mut suffix_parts = Vec::new();
        for (_, c) in &callables {
            let kp = c.key_part();
            suffix_parts.push(kp.clone());
            key.push_str("::");
            key.push_str(&kp);
        }
        let suffix = if suffix_parts.is_empty() {
            String::new()
        } else {
            format!("__{}", suffix_parts.join("_"))
        };
        if let Some(&id) = self.seen_instantiations.get(&key) {
            if id.0 != u32::MAX {
                // already specialized
            }
        } else {
            self.seen_instantiations.insert(key.clone(), DefId(u32::MAX));
            self.pending_instantiations.push(InstantiationRequest {
                key: key.clone(),
                def_id,
                args,
                callables,
                suffix,
            });
        }
        key
    }

    fn queue_generic_call_meta(
        &mut self,
        module: usize,
        node: NodeId,
        def_id: DefId,
        args: Vec<GenericArg>,
        callables: Vec<(u32, CallableArg)>,
        drop_args: Vec<u32>,
        capture_locals: Vec<LocalId>,
        forward_capture_locals: Vec<LocalId>,
    ) {
        if !Self::args_are_concrete(&args) {
            return;
        }
        let key = self.queue_generic_request(def_id, args, callables);
        self.set_node_mono_info(
            module,
            node,
            MonoCallInfo {
                def: DefId(u32::MAX),
                drop_args,
                capture_locals,
                forward_capture_locals,
            },
        );
        self.pending_call_meta.push(PendingCallMeta { key, module, node });
    }

    fn process_instantiations(&mut self) {
        let mut guard = 0usize;
        while !self.pending_instantiations.is_empty() {
            let req = self.pending_instantiations.remove(0);
            guard += 1;
            if guard > 10000 {
                break;
            }
            if let Some(&id) = self.seen_instantiations.get(&req.key) {
                if id.0 != u32::MAX {
                    continue;
                }
            }
            self.specialize_function_request(&req);
        }
        // Fill in mono call target ids.
        let pending = std::mem::take(&mut self.pending_call_meta);
        for p in pending {
            if let Some(&def) = self.seen_instantiations.get(&p.key) {
                if def.0 != u32::MAX {
                    let idx = p.node.0 as usize;
                    if let Some(slot) = self.module_infos[p.module].node_mono_info.get_mut(idx) {
                        if let Some(info) = slot.as_mut() {
                            info.def = def;
                        }
                    }
                }
            }
        }
    }

    fn subst_ty_for_specialization(
        &mut self,
        ty: &Ty,
        owner: DefId,
        args: &[GenericArg],
        param_locals: &HashMap<String, LocalId>,
        node_map: &mut HashMap<NodeId, NodeId>,
        ref_map: &mut HashMap<u32, u32>,
    ) -> Ty {
        match ty {
            Ty::Refined(base, rid) => {
                let new_base = self.subst_ty_for_specialization(
                    base,
                    owner,
                    args,
                    param_locals,
                    node_map,
                    ref_map,
                );
                let new_rid = if let Some(&nr) = ref_map.get(rid) {
                    nr
                } else {
                    let info = match self.refinements.get(*rid as usize).cloned() {
                        Some(i) => i,
                        None => return Ty::Refined(Box::new(new_base), *rid),
                    };
                    let new_pred = self.clone_ast_node(info.module, info.pred, node_map);
                    let mut new_scope = Vec::new();
                    for (name, binding) in &info.generic_scope {
                        let nb = match binding {
                            GenericBinding::ConcreteConst(cv, ty) => {
                                GenericBinding::ConcreteConst(cv.subst(owner, args), *ty)
                            }
                            GenericBinding::Const { owner: o, index, ty, .. } if *o == owner => {
                                match args.get(*index as usize) {
                                    Some(GenericArg::Const(ConstVal::Lit(v))) => {
                                        GenericBinding::ConcreteConst(ConstVal::Lit(*v), *ty)
                                    }
                                    Some(GenericArg::Const(c)) => {
                                        GenericBinding::ConcreteConst(c.clone(), *ty)
                                    }
                                    _ => binding.clone(),
                                }
                            }
                            GenericBinding::Type { owner: o, index, .. } if *o == owner => {
                                match args.get(*index as usize) {
                                    Some(GenericArg::Type(t)) => GenericBinding::ConcreteType(t.clone()),
                                    _ => binding.clone(),
                                }
                            }
                            other => other.clone(),
                        };
                        new_scope.push((name.clone(), nb));
                    }
                    let mut new_extra = Vec::new();
                    for (name, lid) in &info.extra_locals {
                        if let Some(&nl) = param_locals.get(name) {
                            new_extra.push((name.clone(), nl));
                        } else {
                            new_extra.push((name.clone(), *lid));
                        }
                    }
                    let bound = self.new_local(
                        info.module,
                        None,
                        info.var_name.clone(),
                        new_base.clone(),
                        false,
                        true,
                        info.var_span,
                    );
                    let nr = self.refinements.len() as u32;
                    self.refinements.push(RefinementInfo {
                        base: new_base.clone(),
                        pred: new_pred,
                        module: info.module,
                        bound_local: bound,
                        var_name: info.var_name.clone(),
                        var_span: info.var_span,
                        span: info.span,
                        pred_span: info.pred_span,
                        extra_locals: new_extra,
                        generic_scope: new_scope,
                    });
                    ref_map.insert(*rid, nr);
                    nr
                };
                Ty::Refined(Box::new(new_base), new_rid)
            }
            Ty::Ref { is_const, inner } => Ty::Ref {
                is_const: *is_const,
                inner: Box::new(self.subst_ty_for_specialization(
                    inner, owner, args, param_locals, node_map, ref_map,
                )),
            },
            Ty::Slice { is_const, inner } => Ty::Slice {
                is_const: *is_const,
                inner: Box::new(self.subst_ty_for_specialization(
                    inner, owner, args, param_locals, node_map, ref_map,
                )),
            },
            Ty::Array { elem, len } => Ty::Array {
                elem: Box::new(self.subst_ty_for_specialization(
                    elem, owner, args, param_locals, node_map, ref_map,
                )),
                len: len.subst(owner, args),
            },
            Ty::ArraySeq { elem, kind } => Ty::ArraySeq {
                elem: Box::new(self.subst_ty_for_specialization(
                    elem, owner, args, param_locals, node_map, ref_map,
                )),
                kind: match kind {
                    SeqKindTy::Bounded(Some(n)) => SeqKindTy::Bounded(Some(n.subst(owner, args))),
                    other => other.clone(),
                },
            },
            Ty::Optional(inner) => Ty::Optional(Box::new(self.subst_ty_for_specialization(
                inner, owner, args, param_locals, node_map, ref_map,
            ))),
            Ty::ErrorUnion(ok, err) => Ty::ErrorUnion(
                Box::new(self.subst_ty_for_specialization(
                    ok, owner, args, param_locals, node_map, ref_map,
                )),
                Box::new(self.subst_ty_for_specialization(
                    err, owner, args, param_locals, node_map, ref_map,
                )),
            ),
            Ty::Tuple(ts) => Ty::Tuple(
                ts.iter()
                    .map(|t| {
                        self.subst_ty_for_specialization(
                            t, owner, args, param_locals, node_map, ref_map,
                        )
                    })
                    .collect(),
            ),
            Ty::Struct { def, args: gargs } => Ty::Struct {
                def: *def,
                args: gargs.iter().map(|a| subst_generic_arg(a, owner, args)).collect(),
            },
            Ty::Enum { def, var_mode, args: gargs } => Ty::Enum {
                def: *def,
                var_mode: *var_mode,
                args: gargs.iter().map(|a| subst_generic_arg(a, owner, args)).collect(),
            },
            Ty::Handle(inner) => Ty::Handle(Box::new(self.subst_ty_for_specialization(
                inner, owner, args, param_locals, node_map, ref_map,
            ))),
            Ty::Pool(inner) => Ty::Pool(Box::new(self.subst_ty_for_specialization(
                inner, owner, args, param_locals, node_map, ref_map,
            ))),
            Ty::Queue(inner) => Ty::Queue(Box::new(self.subst_ty_for_specialization(
                inner, owner, args, param_locals, node_map, ref_map,
            ))),
            Ty::Fn { params, ret } => Ty::Fn {
                params: params
                    .iter()
                    .map(|t| {
                        self.subst_ty_for_specialization(
                            t, owner, args, param_locals, node_map, ref_map,
                        )
                    })
                    .collect(),
                ret: Box::new(self.subst_ty_for_specialization(
                    ret, owner, args, param_locals, node_map, ref_map,
                )),
            },
            other => other.clone(),
        }
    }

    fn specialize_function_request(&mut self, req: &InstantiationRequest) {
        if let Some(&id) = self.seen_instantiations.get(&req.key) {
            if id.0 != u32::MAX {
                return;
            }
        }
        let def = self.defs[req.def_id.0 as usize].clone();
        let DefKind::Fn(template) = def.kind.clone() else { return };
        let module = def.module;
        let Some(body) = template.body else { return };

        // Callable parameters are compile-time-only: they do not appear in
        // the runtime signature. Their calls are rewritten to direct calls
        // to the specialized callable (closure helper or named function).
        let dropped: std::collections::HashSet<u32> =
            req.callables.iter().map(|(i, _)| *i).collect();

        // Synthesize closure helpers and build callable substitution map.
        let mut subst_map: HashMap<String, CallableSubst> = HashMap::new();
        let mut hidden_capture_params: Vec<(String, Ty, Span)> = Vec::new();
        for (pidx, callable) in &req.callables {
            let Some(old_param) = template.params.get(*pidx as usize) else { continue };
            match callable {
                CallableArg::Named(target) => {
                    subst_map.insert(
                        old_param.name.clone(),
                        CallableSubst { def: *target, forward_capture_locals: Vec::new() },
                    );
                }
                CallableArg::Forwarded(target, count) => {
                    // The caller already holds references to these captures.
                    // Preserve their order after any newly borrowed captures.
                    subst_map.insert(old_param.name.clone(), CallableSubst {
                        def: *target, forward_capture_locals: Vec::with_capacity(*count),
                    });
                }
                CallableArg::Closure(info) => {
                    let (helper_id, cap_count) = self.synthesize_closure_helper(info);
                    let mut forward = Vec::new();
                    for ci in 0..cap_count {
                        let cap = &info.captures[ci];
                        let name = format!("__levy_cap_{}_{}", self.closure_counter, ci);
                        let ty = Ty::Ref { is_const: false, inner: Box::new(cap.ty.clone()) };
                        let local = self.new_local_pub(
                            module,
                            None, // patched below after synthetic node is made
                            name.clone(),
                            ty.clone(),
                            false,
                            false,
                            template.span,
                        );
                        forward.push(local);
                        hidden_capture_params.push((name, ty, template.span));
                    }
                    subst_map.insert(
                        old_param.name.clone(),
                        CallableSubst { def: helper_id, forward_capture_locals: forward },
                    );
                }
            }
        }

        // Substitute concrete parameter/return types for non-callable params.
        for (idx, callable) in &req.callables {
            if let CallableArg::Forwarded(target, count) = callable {
                let DefKind::Fn(f) = &self.defs[target.0 as usize].kind else { unreachable!() };
                for (i, cap) in f.params[f.params.len() - count..].iter().enumerate() {
                    hidden_capture_params.push((format!("__levy_forward_{idx}_{i}"), cap.ty.clone(), template.span));
                }
            }
        }
        let mut concrete_params: Vec<(String, Ty, bool, Option<NodeId>, Span)> = Vec::new();
        for (i, old) in template.params.iter().enumerate() {
            if dropped.contains(&(i as u32)) {
                continue;
            }
            let ty = subst_ty(&old.ty, req.def_id, &req.args);
            concrete_params.push((old.name.clone(), ty, old.is_var, old.default, old.span));
        }
        let mut ret = subst_ty(&template.ret, req.def_id, &req.args);

        // Clone the template body and contracts into the same module AST.
        let mut map = HashMap::new();
        let cloned_body = self.clone_ast_node(module, body, &mut map);
        let src_decl = match self.loaded.modules[module].ast.kind(def.node) {
            NodeKind::Fn(d) => d.clone(),
            _ => unreachable!(),
        };
        let mut cloned_contracts = Vec::new();
        for c in &src_decl.contracts {
            let new_expr = self.clone_ast_node(module, c.expr, &mut map);
            let new_target = match &c.target {
                Some(ErrorTarget::Any) => Some(ErrorTarget::Any),
                Some(ErrorTarget::Named { qual, variant, span }) => Some(ErrorTarget::Named {
                    qual: qual.clone(),
                    variant: variant.clone(),
                    span: *span,
                }),
                None => None,
            };
            let new_span = c.keyword_span.merge(self.loaded.modules[module].ast.span(new_expr));
            cloned_contracts.push(ContractClause {
                kind: c.kind,
                target: new_target,
                expr: new_expr,
                expr_span: c.expr_span,
                span: new_span,
                keyword_span: c.keyword_span,
            });
        }
        let synthetic_node = self.make_synthetic_fn_decl(
            module,
            &template,
            cloned_body,
            template.purity,
            cloned_contracts,
        );

        // Create concrete parameter locals for the specialization.
        let mut params = Vec::new();
        for (name, ty, is_var, default, span) in concrete_params {
            let local = self.new_local_pub(
                module,
                Some(synthetic_node),
                name.clone(),
                ty.clone(),
                is_var,
                false,
                span,
            );
            params.push(ParamInfo {
                name,
                ty,
                is_var,
                default,
                span,
                local,
            });
        }
        // Instantiate refinement predicates in the concrete parameter/return
        // types so predicates mentioning const generic parameters or earlier
        // value parameters evaluate in the specialization's scope.
        {
            let mut param_locals: HashMap<String, LocalId> = HashMap::new();
            for p in &params {
                param_locals.insert(p.name.clone(), p.local);
            }
            let mut ref_map: HashMap<u32, u32> = HashMap::new();
            for p in params.iter_mut() {
                p.ty = self.subst_ty_for_specialization(
                    &p.ty,
                    req.def_id,
                    &req.args,
                    &param_locals,
                    &mut map,
                    &mut ref_map,
                );
            }
            ret = self.subst_ty_for_specialization(
                &ret,
                req.def_id,
                &req.args,
                &param_locals,
                &mut map,
                &mut ref_map,
            );
        }
        // Hidden capture reference parameters appended after ordinary params.
        let mut forward_by_index: Vec<LocalId> = Vec::new();
        for (name, ty, span) in hidden_capture_params {
            let local = self.new_local_pub(
                module,
                Some(synthetic_node),
                name.clone(),
                ty.clone(),
                false,
                false,
                span,
            );
            forward_by_index.push(local);
            params.push(ParamInfo {
                name,
                ty,
                is_var: false,
                default: None,
                span,
                local,
            });
        }
        // Patch the forward_capture_locals to the actual hidden param locals.
        {
            let mut cidx = 0usize;
            for (pidx, callable) in &req.callables {
                if let (CallableArg::Closure(info), Some(old_param)) =
                    (callable, template.params.get(*pidx as usize))
                {
                    let n = info.captures.len();
                    if let Some(sub) = subst_map.get_mut(&old_param.name) {
                        sub.forward_capture_locals = forward_by_index[cidx..cidx + n].to_vec();
                    }
                    cidx += n;
                }
            }
            for (pidx, callable) in &req.callables {
                if let CallableArg::Forwarded(_, count) = callable {
                    let sub = subst_map.get_mut(&template.params[*pidx as usize].name).unwrap();
                    sub.forward_capture_locals = forward_by_index[cidx..cidx + count].to_vec();
                    cidx += count;
                }
            }
        }

        let mut mono_name = self.mono_mangle(&template.name, req.def_id, &req.args);
        if !req.suffix.is_empty() {
            mono_name.push_str(&req.suffix);
        }
        let def_id = DefId(self.defs.len() as u32);
        self.defs.push(Def {
            module,
            node: synthetic_node,
            name: mono_name.clone(),
            is_pub: false,
            span: def.span,
            kind: DefKind::Fn(FnInfo {
                is_thread: template.is_thread,
                name: mono_name,
                contract_name: Some(template.name.clone()),
                params: params.clone(),
                ret: ret.clone(),
                is_recursive: template.is_recursive,
                body: Some(cloned_body),
                purity: template.purity,
                span: template.span,
                signature_span: template.signature_span,
                linkage: FnLinkage::Normal,
            }),
            generics: Vec::new(),
        });
        self.seen_instantiations.insert(req.key.clone(), def_id);

        // Save and install concrete generic bindings for the body.
        let saved_scope = self.generic_scope.clone();
        let mut scope = HashMap::new();
        for (g, arg) in template_generics_for_def(&self.defs, req.def_id)
            .iter()
            .zip(req.args.iter())
        {
            let binding = match (arg, &g.kind) {
                (GenericArg::Type(t), _) => GenericBinding::ConcreteType(t.clone()),
                (GenericArg::Const(c), k) => {
                    let ty = match k {
                        GenericParamKindInfo::Const { ty } => {
                            ty.strip_refined().as_int().unwrap_or(IntTy::Usize)
                        }
                        _ => IntTy::Usize,
                    };
                    GenericBinding::ConcreteConst(c.clone(), ty)
                }
            };
            scope.insert(g.name.clone(), binding);
        }
        self.generic_scope = scope;
        self.grow_node_tables(module);
        self.callable_subst.push(subst_map);
        let saved_target = self.current_self_target;
        self.current_self_target = Some((req.def_id, def_id));
        self.check_specialized_body(module, synthetic_node, cloned_body, &params, &ret, template.purity, Some(def_id));
        self.current_self_target = saved_target;
        self.callable_subst.pop();
        self.generic_scope = saved_scope;
    }

    fn check_specialized_body(
        &mut self,
        module: usize,
        fn_node: NodeId,
        body: NodeId,
        params: &[ParamInfo],
        ret: &Ty,
        purity: Purity,
        def_id: Option<DefId>,
    ) {
        if let Some(did) = def_id {
            self.check_fn_contracts(did, module, fn_node, params, ret, purity);
        }
        let mut ctx = FnCtx::new(module, fn_node, ret.clone());
        ctx.purity = purity;
        ctx.self_def = def_id;
        ctx.spec_body = purity == Purity::Spec;
        for p in params {
            ctx.scopes[0].insert(p.name.clone(), p.local);
        }
        let _ = self.check_block(&mut ctx, body, Some(ret.clone()));
        if purity == Purity::Pure {
            self.check_pure_fn_escapes(module, fn_node, body, params);
        }
    }

    fn lookup_callable_subst(&self, name: &str) -> Option<CallableSubst> {
        for frame in self.callable_subst.iter().rev() {
            if let Some(s) = frame.get(name) {
                return Some(s.clone());
            }
        }
        None
    }

    fn check_substituted_callable_call(
        &mut self,
        ctx: &mut FnCtx,
        node: NodeId,
        callee: NodeId,
        subst: &CallableSubst,
        args: &[NodeId],
        span: Span,
    ) -> Ty {
        let module = ctx.module;
        let target_def = subst.def;
        let target = self.defs.get(target_def.0 as usize).cloned();
        let Some(target) = target else {
            self.err_pub("E1004", "internal: missing specialized callable target", span);
            return Ty::Error;
        };
        let DefKind::Fn(finfo) = target.kind.clone() else {
            self.err_pub("E1004", "callable target is not a function", span);
            return Ty::Error;
        };
        let hidden = subst.forward_capture_locals.len();
        let user_count = finfo.params.len().saturating_sub(hidden);
        if args.len() != user_count {
            self.err_pub(
                "E1006",
                format!(
                    "callable expects {} argument{}, found {}",
                    user_count,
                    if user_count == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            );
        }
        for (i, &arg) in args.iter().enumerate() {
            let Some(p) = finfo.params.get(i) else {
                let _ = self.check_expr(ctx, arg, None);
                continue;
            };
            let at = self.check_expr(ctx, arg, Some(p.ty.clone()));
            let at = self.finalize_pub(module, arg, &at);
            if !self.coerce_pub(ctx, arg, &at, &p.ty) {
                let sp = self.span_of(module, arg);
                self.mismatch(sp, &p.ty, &at);
            }
        }
        self.check_function_call_purity(ctx, &finfo.name, finfo.purity, span);
        self.set_expr_res(module, callee, Resolution::Def(target_def));
        let fn_ty = Ty::Fn {
            params: finfo.params[..user_count].iter().map(|p| p.ty.clone()).collect(),
            ret: Box::new(finfo.ret.clone()),
        };
        self.set_expr_ty(module, callee, fn_ty);
        self.set_node_mono_info(
            module,
            node,
            MonoCallInfo {
                def: target_def,
                drop_args: Vec::new(),
                capture_locals: Vec::new(),
                forward_capture_locals: subst.forward_capture_locals.clone(),
            },
        );
        finfo.ret
    }

    fn synthesize_closure_helper(&mut self, info: &ClosureInfo) -> (DefId, usize) {
        let cmodule = info.module;
        let ast = &self.loaded.modules[cmodule].ast;
        let body = match ast.expr(info.node) {
            ExprKind::Closure { body, .. } => *body,
            _ => {
                // Fallback: empty unit body.
                let span = ast.span(info.node);
                let blk = self.loaded.modules[cmodule]
                    .ast
                    .add(NodeKind::Block(Block { stmts: Vec::new(), tail: None, span }), span);
                let id = self.loaded.modules[cmodule]
                    .ast
                    .add(NodeKind::Expr(ExprKind::Block(blk)), span);
                id
            }
        };
        self.closure_counter += 1;
        let suffix = self.closure_counter;
        let cap_count = info.captures.len();
        let cap_map: HashMap<LocalId, String> = info
            .captures
            .iter()
            .enumerate()
            .map(|(i, c)| (c.local, format!("__levy_cap_{}_{}", suffix, i)))
            .collect();

        // Clone closure body into the closure's module.
        let mut map = HashMap::new();
        let cloned_body = self.clone_ast_node(cmodule, body, &mut map);
        // Rewrite captured local references into dereferences of hidden
        // capture reference parameters.
        let mut rewrites: Vec<(NodeId, LocalId, Span)> = Vec::new();
        for (&orig, &cloned) in map.iter() {
            let res = self.module_infos[cmodule]
                .resolutions
                .get(orig.0 as usize)
                .copied()
                .unwrap_or(Resolution::None);
            if let Resolution::Local(lid) = res {
                if cap_map.contains_key(&lid) {
                    let is_path = matches!(
                        self.loaded.modules[cmodule].ast.kind(cloned),
                        NodeKind::Expr(ExprKind::Path { .. })
                    );
                    if is_path {
                        let span = self.loaded.modules[cmodule].ast.span(cloned);
                        rewrites.push((cloned, lid, span));
                    }
                }
            }
        }
        for (cloned, lid, span) in rewrites {
            let hidden = cap_map[&lid].clone();
            let path_id = self.loaded.modules[cmodule].ast.add(
                NodeKind::Expr(ExprKind::Path {
                    qual: vec![Name::new(hidden, span)],
                    args: Vec::new(),
                }),
                span,
            );
            self.grow_node_tables(cmodule);
            self.loaded.modules[cmodule].ast.nodes[cloned.0 as usize].kind =
                NodeKind::Expr(ExprKind::Unary { op: UnaryOp::Deref, expr: path_id });
        }
        // If closure body is a block expression, use its Block node directly so
        // explicit `return` statements behave like a function body. Other
        // expressions become a tail-expression block.
        let helper_block = match self.loaded.modules[cmodule].ast.kind(cloned_body) {
            NodeKind::Block(_) => cloned_body,
            NodeKind::Expr(ExprKind::Block(bid)) => *bid,
            _ => {
                let span = self.loaded.modules[cmodule].ast.span(cloned_body);
                let bid = self.loaded.modules[cmodule].ast.add(
                    NodeKind::Block(Block { stmts: Vec::new(), tail: Some(cloned_body), span }),
                    span,
                );
                self.grow_node_tables(cmodule);
                bid
            }
        };
        let span = self.loaded.modules[cmodule].ast.span(info.node);
        let helper_name = format!("__levy_closure_{}_{}", info.module, suffix);
        let template_fn = FnInfo {
            is_thread: false,
            name: helper_name.clone(),
            contract_name: None,
            params: Vec::new(),
            ret: info.ret.clone(),
            is_recursive: false,
            body: Some(helper_block),
            purity: Purity::Ordinary,
            span,
            signature_span: span,
            linkage: FnLinkage::Normal,
        };
        let synthetic_node = self.make_synthetic_fn_decl(cmodule, &template_fn, helper_block, Purity::Ordinary, Vec::new());
        let mut helper_params: Vec<ParamInfo> = Vec::new();
        for (name, ty) in &info.params {
            let local = self.new_local_pub(
                cmodule,
                Some(synthetic_node),
                name.clone(),
                ty.clone(),
                false,
                false,
                span,
            );
            helper_params.push(ParamInfo {
                name: name.clone(),
                ty: ty.clone(),
                is_var: false,
                default: None,
                span,
                local,
            });
        }
        for (i, cap) in info.captures.iter().enumerate() {
            let name = cap_map[&cap.local].clone();
            let ty = Ty::Ref { is_const: false, inner: Box::new(cap.ty.clone()) };
            let local = self.new_local_pub(
                cmodule,
                Some(synthetic_node),
                name.clone(),
                ty.clone(),
                false,
                false,
                span,
            );
            let _ = i;
            helper_params.push(ParamInfo {
                name,
                ty,
                is_var: false,
                default: None,
                span,
                local,
            });
        }
        let helper_id = DefId(self.defs.len() as u32);
        self.defs.push(Def {
            module: cmodule,
            node: synthetic_node,
            name: helper_name.clone(),
            is_pub: false,
            span,
            kind: DefKind::Fn(FnInfo {
                is_thread: false,
                name: helper_name,
                contract_name: None,
                params: helper_params.clone(),
                ret: info.ret.clone(),
                is_recursive: false,
                body: Some(helper_block),
                purity: Purity::Ordinary,
                span,
                signature_span: span,
                linkage: FnLinkage::Normal,
            }),
            generics: Vec::new(),
        });

        // Check the helper body under the closure's captured generic scope.
        let saved_scope = self.generic_scope.clone();
        self.generic_scope = info.generic_scope.iter().cloned().collect();
        let saved_subst = std::mem::take(&mut self.callable_subst);
        self.grow_node_tables(cmodule);
        self.check_specialized_body(cmodule, synthetic_node, helper_block, &helper_params, &info.ret, Purity::Ordinary, None);
        self.callable_subst = saved_subst;
        self.generic_scope = saved_scope;
        (helper_id, cap_count)
    }

    fn make_synthetic_fn_decl(
        &mut self,
        module: usize,
        template: &FnInfo,
        body: NodeId,
        purity: Purity,
        contracts: Vec<ContractClause>,
    ) -> NodeId {
        let span = template.span;
        let decl = FnDecl {
            is_pub: false,
            modifier: FnModifier::None,
            purity,
            is_recursive: template.is_recursive,
            name: Name::new(template.name.clone(), span),
            generics: Vec::new(),
            self_param: None,
            params: Vec::new(),
            ret: None,
            contracts,
            body: FnBody::Block(body),
            span,
            signature_span: template.signature_span,
        };
        let id = self.loaded.modules[module]
            .ast
            .add(NodeKind::Fn(decl), span);
        self.grow_node_tables(module);
        id
    }

    // ------------------------------------------------------------------
    // AST deep clone
    // ------------------------------------------------------------------

    fn clone_ast_node(
        &mut self,
        module: usize,
        node: NodeId,
        map: &mut HashMap<NodeId, NodeId>,
    ) -> NodeId {
        if let Some(&n) = map.get(&node) {
            return n;
        }
        let orig = self.loaded.modules[module].ast.node(node).clone();
        let span = orig.span;
        macro_rules! cl {
            ($id:expr) => {
                self.clone_ast_node(module, $id, map)
            };
        }
        macro_rules! clo {
            ($e:expr) => {
                match $e {
                    Some(x) => Some(cl!(x)),
                    None => None,
                }
            };
        }
        let kind = match orig.kind {
            NodeKind::Import(mut imp) => {
                imp.spec = match imp.spec {
                    ImportSpec::Alias(a) => ImportSpec::Alias(a),
                    ImportSpec::Items(v) => ImportSpec::Items(v),
                    ImportSpec::None => ImportSpec::None,
                };
                NodeKind::Import(imp)
            }
            NodeKind::Struct(mut s) => {
                s.generics = s.generics.into_iter().map(|x| cl!(x)).collect();
                s.fields = s.fields.into_iter().map(|x| cl!(x)).collect();
                NodeKind::Struct(s)
            }
            NodeKind::Enum(mut e) => {
                e.generics = e.generics.into_iter().map(|x| cl!(x)).collect();
                e.variants = e.variants.into_iter().map(|x| cl!(x)).collect();
                NodeKind::Enum(e)
            }
            NodeKind::Impl(mut i) => {
                i.generics = i.generics.into_iter().map(|x| cl!(x)).collect();
                i.type_args = i.type_args.into_iter().map(|x| cl!(x)).collect();
                i.methods = i.methods.into_iter().map(|x| cl!(x)).collect();
                NodeKind::Impl(i)
            }
            NodeKind::TypeAlias(mut t) => {
                t.generics = t.generics.into_iter().map(|x| cl!(x)).collect();
                t.ty = cl!(t.ty);
                NodeKind::TypeAlias(t)
            }
            NodeKind::Fn(mut f) => {
                f.generics = f.generics.into_iter().map(|x| cl!(x)).collect();
                f.self_param = clo!(f.self_param);
                f.params = f.params.into_iter().map(|x| cl!(x)).collect();
                f.ret = clo!(f.ret);
                f.contracts = f
                    .contracts
                    .into_iter()
                    .map(|mut c| {
                        c.expr = cl!(c.expr);
                        c
                    })
                    .collect();
                f.body = match f.body {
                    FnBody::Block(b) => FnBody::Block(cl!(b)),
                    other => other,
                };
                NodeKind::Fn(f)
            }
            NodeKind::ExternBlock(mut e) => {
                e.members = e.members.into_iter().map(|x| cl!(x)).collect();
                NodeKind::ExternBlock(e)
            }
            NodeKind::Global(mut g) => {
                g.ty = clo!(g.ty);
                g.init = clo!(g.init);
                NodeKind::Global(g)
            }
            NodeKind::Field(mut f) => {
                f.ty = cl!(f.ty);
                f.default = clo!(f.default);
                NodeKind::Field(f)
            }
            NodeKind::Variant(mut v) => {
                v.fields = match v.fields {
                    VariantFields::Unit => VariantFields::Unit,
                    VariantFields::Tuple(fs) => VariantFields::Tuple(fs.into_iter().map(|x| cl!(x)).collect()),
                    VariantFields::Struct(fs) => VariantFields::Struct(fs.into_iter().map(|x| cl!(x)).collect()),
                };
                NodeKind::Variant(v)
            }
            NodeKind::Param(mut p) => {
                p.ty = cl!(p.ty);
                p.default = clo!(p.default);
                NodeKind::Param(p)
            }
            NodeKind::GenericParam(mut g) => {
                g.kind = match g.kind {
                    GenericParamKind::Type { name, bound } => {
                        GenericParamKind::Type { name, bound: clo!(bound) }
                    }
                    GenericParamKind::Const { name, ty } => {
                        let ty = cl!(ty);
                        GenericParamKind::Const { name, ty }
                    }
                };
                NodeKind::GenericParam(g)
            }
            NodeKind::SelfParam(mut s) => {
                s.ty = clo!(s.ty);
                NodeKind::SelfParam(s)
            }
            NodeKind::Type(t) => {
                let t = match t {
                    TypeNode::Error => TypeNode::Error,
                    TypeNode::Prim(p) => TypeNode::Prim(p),
                    TypeNode::Path { qual, args, var_mode } => TypeNode::Path {
                        qual,
                        args: args.into_iter().map(|x| cl!(x)).collect(),
                        var_mode,
                    },
                    TypeNode::Ref { is_const, inner } => TypeNode::Ref { is_const, inner: cl!(inner) },
                    TypeNode::Slice { is_const, inner } => TypeNode::Slice { is_const, inner: cl!(inner) },
                    TypeNode::ArrayFixed { elem, len } => TypeNode::ArrayFixed { elem: cl!(elem), len: cl!(len) },
                    TypeNode::ArraySeq { elem, kind } => TypeNode::ArraySeq {
                        elem: cl!(elem),
                        kind: match kind {
                            SeqKind::Bounded(Some(n)) => SeqKind::Bounded(Some(cl!(n))),
                            other => other,
                        },
                    },
                    TypeNode::Optional { inner } => TypeNode::Optional { inner: cl!(inner) },
                    TypeNode::ErrorUnion { ok, err } => TypeNode::ErrorUnion { ok: cl!(ok), err: cl!(err) },
                    TypeNode::Tuple { elems } => TypeNode::Tuple {
                        elems: elems.into_iter().map(|x| cl!(x)).collect(),
                    },
                    TypeNode::Fn { params, ret } => TypeNode::Fn {
                        params: params.into_iter().map(|x| cl!(x)).collect(),
                        ret: clo!(ret),
                    },
                    TypeNode::Refinement { name, ty, pred, pred_span } => TypeNode::Refinement {
                        name,
                        ty: cl!(ty),
                        pred: cl!(pred),
                        pred_span,
                    },
                    TypeNode::Handle { inner } => TypeNode::Handle { inner: cl!(inner) },
                };
                NodeKind::Type(t)
            }
            NodeKind::TypeArg(a) => NodeKind::TypeArg(match a {
                TypeArgKind::Type(t) => TypeArgKind::Type(cl!(t)),
                TypeArgKind::Const(e) => TypeArgKind::Const(cl!(e)),
            }),
            NodeKind::Pattern(p) => NodeKind::Pattern(self.clone_pattern_kind(module, p, map)),
            NodeKind::FieldPat(mut fp) => {
                fp.pat = clo!(fp.pat);
                NodeKind::FieldPat(fp)
            }
            NodeKind::Stmt(s) => NodeKind::Stmt(match s {
                StmtKind::Let { kind, pat, ty, init, span } => StmtKind::Let {
                    kind,
                    pat: cl!(pat),
                    ty: clo!(ty),
                    init: clo!(init),
                    span,
                },
                StmtKind::Defer { body, span } => StmtKind::Defer { body: cl!(body), span },
                StmtKind::Guard { kind, span } => StmtKind::Guard {
                    kind: match kind {
                        GuardKind::Let { pat, expr, else_block } => GuardKind::Let {
                            pat: cl!(pat),
                            expr: cl!(expr),
                            else_block: cl!(else_block),
                        },
                        GuardKind::Expr { cond, else_block, semi } => GuardKind::Expr {
                            cond: cl!(cond),
                            else_block: clo!(else_block),
                            semi,
                        },
                    },
                    span,
                },
                StmtKind::Assert { cond, span } => StmtKind::Assert { cond: cl!(cond), span },
                StmtKind::Assign { lhs, op, rhs, op_span, span } => StmtKind::Assign {
                    lhs: cl!(lhs),
                    op,
                    rhs: cl!(rhs),
                    op_span,
                    span,
                },
                StmtKind::Expr { expr, has_semi, span } => StmtKind::Expr {
                    expr: cl!(expr),
                    has_semi,
                    span,
                },
            }),
            NodeKind::Expr(e) => NodeKind::Expr(match e {
                ExprKind::Error
                | ExprKind::IntLit { .. }
                | ExprKind::FloatLit(_)
                | ExprKind::CharLit(_)
                | ExprKind::StrLit(_)
                | ExprKind::BoolLit(_)
                | ExprKind::NullLit
                | ExprKind::SelfExpr
                | ExprKind::Continue => e,
                ExprKind::Path { qual, args } => ExprKind::Path {
                    qual,
                    args: args.into_iter().map(|x| cl!(x)).collect(),
                },
                ExprKind::StructLit { qual, args, fields, rest } => ExprKind::StructLit {
                    qual,
                    args: args.into_iter().map(|x| cl!(x)).collect(),
                    fields: fields.into_iter().map(|x| cl!(x)).collect(),
                    rest,
                },
                ExprKind::Tuple(es) => ExprKind::Tuple(es.into_iter().map(|x| cl!(x)).collect()),
                ExprKind::ArrayLit(ArrayElems::List(es)) => {
                    ExprKind::ArrayLit(ArrayElems::List(es.into_iter().map(|x| cl!(x)).collect()))
                }
                ExprKind::ArrayLit(ArrayElems::Repeat(v, n)) => {
                    ExprKind::ArrayLit(ArrayElems::Repeat(cl!(v), cl!(n)))
                }
                ExprKind::Unary { op, expr } => ExprKind::Unary { op, expr: cl!(expr) },
                ExprKind::Binary { op, lhs, rhs, op_span } => ExprKind::Binary {
                    op,
                    lhs: cl!(lhs),
                    rhs: cl!(rhs),
                    op_span,
                },
                ExprKind::Cast { expr, ty, kind } => ExprKind::Cast {
                    expr: cl!(expr),
                    ty: cl!(ty),
                    kind,
                },
                ExprKind::Call { callee, args } => ExprKind::Call {
                    callee: cl!(callee),
                    args: args.into_iter().map(|x| cl!(x)).collect(),
                },
                ExprKind::Field { base, name } => ExprKind::Field { base: cl!(base), name },
                ExprKind::TupleIndex { base, index } => ExprKind::TupleIndex { base: cl!(base), index },
                ExprKind::Index { base, index } => ExprKind::Index { base: cl!(base), index: cl!(index) },
                ExprKind::Slice { base, lo, hi, inclusive } => ExprKind::Slice {
                    base: cl!(base),
                    lo: clo!(lo),
                    hi: clo!(hi),
                    inclusive,
                },
                ExprKind::Try(t) => ExprKind::Try(cl!(t)),
                ExprKind::Bang(t) => ExprKind::Bang(cl!(t)),
                ExprKind::TypeApply { base, args } => ExprKind::TypeApply {
                    base: cl!(base),
                    args: args.into_iter().map(|x| cl!(x)).collect(),
                },
                ExprKind::Closure { params, body } => ExprKind::Closure {
                    params: params.into_iter().map(|x| cl!(x)).collect(),
                    body: cl!(body),
                },
                ExprKind::Quant { is_forall, var, lo, hi, hi_inclusive, body } => ExprKind::Quant {
                    is_forall,
                    var,
                    lo: cl!(lo),
                    hi: cl!(hi),
                    hi_inclusive,
                    body: cl!(body),
                },
                ExprKind::If { let_pat, cond, then_block, else_branch } => ExprKind::If {
                    let_pat: clo!(let_pat),
                    cond: cl!(cond),
                    then_block: cl!(then_block),
                    else_branch: clo!(else_branch),
                },
                ExprKind::Match { scrut, arms } => ExprKind::Match {
                    scrut: cl!(scrut),
                    arms: arms.into_iter().map(|x| cl!(x)).collect(),
                },
                ExprKind::While { let_pat, cond, contracts, body } => ExprKind::While {
                    let_pat: clo!(let_pat),
                    cond: cl!(cond),
                    contracts: contracts
                        .into_iter()
                        .map(|mut c| { c.expr = cl!(c.expr); c })
                        .collect(),
                    body: cl!(body),
                },
                ExprKind::For { binding, iter, range_end, contracts, body } => ExprKind::For {
                    binding: ForBinding {
                        by_ref: binding.by_ref,
                        first: binding.first,
                        first_wildcard: binding.first_wildcard,
                        first_ty: clo!(binding.first_ty),
                        second: binding.second,
                        second_wildcard: binding.second_wildcard,
                        second_ty: clo!(binding.second_ty),
                        span: binding.span,
                    },
                    iter: cl!(iter),
                    range_end: match range_end {
                        Some((e, inc)) => Some((cl!(e), inc)),
                        None => None,
                    },
                    contracts: contracts
                        .into_iter()
                        .map(|mut c| { c.expr = cl!(c.expr); c })
                        .collect(),
                    body: cl!(body),
                },
                ExprKind::Loop { body } => ExprKind::Loop { body: cl!(body) },
                ExprKind::Block(b) => ExprKind::Block(cl!(b)),
                ExprKind::Return(e) => ExprKind::Return(clo!(e)),
                ExprKind::Bail { expr, target, target_span } => ExprKind::Bail {
                    expr: cl!(expr),
                    target,
                    target_span,
                },
                ExprKind::Break(e) => ExprKind::Break(clo!(e)),
                ExprKind::Builtin(b) => ExprKind::Builtin(match b {
                    Builtin::Copy(e) => Builtin::Copy(cl!(e)),
                    Builtin::Default { type_args } => Builtin::Default {
                        type_args: type_args.into_iter().map(|x| cl!(x)).collect(),
                    },
                    Builtin::Sizeof(t) => Builtin::Sizeof(cl!(t)),
                    Builtin::Spawn { contained, func, type_args, args } => Builtin::Spawn {
                        contained,
                        func,
                        type_args: type_args.into_iter().map(|x| cl!(x)).collect(),
                        args: args.into_iter().map(|x| cl!(x)).collect(),
                    },
                }),
            }),
            NodeKind::Block(mut b) => {
                b.stmts = b.stmts.into_iter().map(|x| cl!(x)).collect();
                b.tail = clo!(b.tail);
                NodeKind::Block(b)
            }
            NodeKind::MatchArm(mut a) => {
                a.pat = cl!(a.pat);
                a.guard = clo!(a.guard);
                a.body = cl!(a.body);
                NodeKind::MatchArm(a)
            }
            NodeKind::FieldInit(mut fi) => {
                fi.value = cl!(fi.value);
                NodeKind::FieldInit(fi)
            }
            NodeKind::ClosureParam(mut cp) => {
                cp.ty = clo!(cp.ty);
                NodeKind::ClosureParam(cp)
            }
            NodeKind::ErrorExpr => NodeKind::ErrorExpr,
            NodeKind::ErrorStmt => NodeKind::ErrorStmt,
            NodeKind::ErrorType => NodeKind::ErrorType,
            NodeKind::ErrorPattern => NodeKind::ErrorPattern,
        };
        let new_id = self.loaded.modules[module].ast.add(kind, span);
        map.insert(node, new_id);
        self.grow_node_tables(module);
        new_id
    }

    fn clone_pattern_kind(
        &mut self,
        module: usize,
        p: PatternKind,
        map: &mut HashMap<NodeId, NodeId>,
    ) -> PatternKind {
        match p {
            PatternKind::Error
            | PatternKind::Wildcard
            | PatternKind::Null
            | PatternKind::Bool(_)
            | PatternKind::IntRange { .. }
            | PatternKind::CharRange { .. }
            | PatternKind::Str(_) => p,
            PatternKind::Tuple(ps) => PatternKind::Tuple(
                ps.into_iter()
                    .map(|x| self.clone_ast_node(module, x, map))
                    .collect(),
            ),
            PatternKind::Path { qual, variant, sub } => PatternKind::Path {
                qual,
                variant,
                sub: match sub {
                    PatternSub::None => PatternSub::None,
                    PatternSub::Tuple(ps) => PatternSub::Tuple(
                        ps.into_iter()
                            .map(|x| self.clone_ast_node(module, x, map))
                            .collect(),
                    ),
                    PatternSub::Struct { fields, rest } => PatternSub::Struct {
                        fields: fields
                            .into_iter()
                            .map(|x| self.clone_ast_node(module, x, map))
                            .collect(),
                        rest,
                    },
                },
            },
            PatternKind::Or(ps) => PatternKind::Or(
                ps.into_iter()
                    .map(|x| self.clone_ast_node(module, x, map))
                    .collect(),
            ),
        }
    }

    // ------------------------------------------------------------------
    // Generic call inference helpers
    // ------------------------------------------------------------------

    fn synth_placeholder_args(&self, def_id: DefId) -> Vec<GenericArg> {
        let gens = self.defs.get(def_id.0 as usize).map(|d| d.generics.clone()).unwrap_or_default();
        gens.iter()
            .enumerate()
            .map(|(i, g)| match &g.kind {
                GenericParamKindInfo::Type { .. } => GenericArg::Type(Ty::TypeParam {
                    owner: def_id,
                    index: i as u32,
                    name: g.name.clone(),
                }),
                GenericParamKindInfo::Const { ty } => {
                    GenericArg::Const(ConstVal::param_typed(
                        def_id,
                        i as u32,
                        g.name.clone(),
                        ty.strip_refined().as_int().unwrap_or(IntTy::Usize),
                    ))
                }
            })
            .collect()
    }

    fn bindings_to_args(&self, def_id: DefId, bindings: &[Option<GenericArg>]) -> Vec<GenericArg> {
        let placeholders = self.synth_placeholder_args(def_id);
        bindings
            .iter()
            .enumerate()
            .map(|(i, b)| b.clone().unwrap_or_else(|| placeholders[i].clone()))
            .collect()
    }

    fn unify_generic_param(
        &mut self,
        owner: DefId,
        param: &Ty,
        actual: &Ty,
        bindings: &mut Vec<Option<GenericArg>>,
    ) {
        match (param.strip_refined(), actual.strip_refined()) {
            (Ty::TypeParam { owner: o, index, .. }, _) if *o == owner => {
                let i = *index as usize;
                if i < bindings.len() && bindings[i].is_none() {
                    bindings[i] = Some(GenericArg::Type(actual.clone()));
                }
            }
            (Ty::Ref { inner: pi, .. }, Ty::Ref { inner: ai, .. }) => {
                self.unify_generic_param(owner, pi, ai, bindings)
            }
            (Ty::Slice { inner: pi, .. }, Ty::Slice { inner: ai, .. }) => {
                self.unify_generic_param(owner, pi, ai, bindings)
            }
            (Ty::Slice { inner: pi, .. }, Ty::Array { elem: ae, .. })
            | (Ty::Slice { inner: pi, .. }, Ty::ArraySeq { elem: ae, .. }) => {
                self.unify_generic_param(owner, pi, ae, bindings)
            }
            (Ty::Slice { inner: pi, .. }, Ty::Ref { inner: ai, .. }) => {
                if let Ty::Array { elem: ae, .. } | Ty::ArraySeq { elem: ae, .. } =
                    ai.strip_refined()
                {
                    self.unify_generic_param(owner, pi, ae, bindings);
                }
            }
            (Ty::Array { elem: pe, len: pl }, Ty::Array { elem: ae, len: al }) => {
                self.unify_generic_param(owner, pe, ae, bindings);
                self.unify_const_param(owner, pl, al, bindings);
            }
            (Ty::ArraySeq { elem: pe, kind: pk }, Ty::ArraySeq { elem: ae, kind: ak }) => {
                self.unify_generic_param(owner, pe, ae, bindings);
                if let (SeqKindTy::Bounded(Some(pl)), SeqKindTy::Bounded(Some(al))) = (pk, ak) {
                    self.unify_const_param(owner, pl, al, bindings);
                }
            }
            (Ty::Array { elem: pe, len: pl }, Ty::ArraySeq { elem: ae, kind: SeqKindTy::Bounded(Some(al)) }) => {
                self.unify_generic_param(owner, pe, ae, bindings);
                self.unify_const_param(owner, pl, al, bindings);
            }
            (Ty::Pool(pi), Ty::Pool(ai)) | (Ty::Handle(pi), Ty::Handle(ai))
            | (Ty::Optional(pi), Ty::Optional(ai)) => self.unify_generic_param(owner, pi, ai, bindings),
            (Ty::ErrorUnion(po, pe), Ty::ErrorUnion(ao, ae)) => {
                self.unify_generic_param(owner, po, ao, bindings);
                self.unify_generic_param(owner, pe, ae, bindings);
            }
            (Ty::Tuple(ps), Ty::Tuple(ts)) if ps.len() == ts.len() => {
                for (p, t) in ps.iter().zip(ts.iter()) {
                    self.unify_generic_param(owner, p, t, bindings);
                }
            }
            (Ty::Fn { params: pp, ret: pr }, Ty::Fn { params: ap, ret: ar }) => {
                if pp.len() == ap.len() {
                    for (p, a) in pp.iter().zip(ap.iter()) {
                        self.unify_generic_param(owner, p, a, bindings);
                    }
                    self.unify_generic_param(owner, pr, ar, bindings);
                }
            }
            (Ty::Struct { def: pd, args: pa }, Ty::Struct { def: ad, args: aa })
            | (Ty::Enum { def: pd, args: pa, .. }, Ty::Enum { def: ad, args: aa, .. })
                if pd == ad =>
            {
                for (p, a) in pa.iter().zip(aa.iter()) {
                    match (p, a) {
                        (GenericArg::Type(pt), GenericArg::Type(at)) => {
                            self.unify_generic_param(owner, pt, at, bindings);
                        }
                        (GenericArg::Const(pc), GenericArg::Const(ac)) => {
                            self.unify_const_param(owner, pc, ac, bindings);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn unify_const_param(
        &mut self,
        owner: DefId,
        param: &ConstVal,
        actual: &ConstVal,
        bindings: &mut Vec<Option<GenericArg>>,
    ) {
        if let ConstVal::Param { owner: o, index, .. } = param {
            if *o == owner {
                let i = *index as usize;
                if i < bindings.len() && bindings[i].is_none() {
                    let val = actual.eval().map(ConstVal::Lit).unwrap_or_else(|| actual.clone());
                    bindings[i] = Some(GenericArg::Const(val));
                }
            }
        }
    }

    fn validate_generic_bindings(
        &mut self,
        module: usize,
        def_id: DefId,
        bindings: &[Option<GenericArg>],
        explicit_count: usize,
        span: Span,
    ) -> bool {
        let gens = self.defs[def_id.0 as usize].generics.clone();
        let mut ok = true;
        for (i, g) in gens.iter().enumerate() {
            if let (GenericParamKindInfo::Const { ty }, Some(Some(GenericArg::Const(cv)))) =
                (&g.kind, bindings.get(i))
            {
                if let (Some(int), Some(n)) = (ty.as_int(), cv.eval()) {
                    if i >= explicit_count && !int.fits(n) {
                        self.err_pub("E0804", format!("const generic argument does not fit in `{}`", int.name()), span);
                        ok = false;
                    }
                }
            }
            if bindings.get(i).and_then(|x| x.as_ref()).is_none() {
                self.err_pub(
                    "E1006",
                    format!(
                        "cannot infer generic parameter `{}`; supply it explicitly with `.[...]`",
                        g.name
                    ),
                    span,
                );
                ok = false;
            }
        }
        if !ok {
            return false;
        }
        let _ = module;
        true
    }

}

fn template_generics_for_def(defs: &[Def], def_id: DefId) -> Vec<GenericParamInfo> {
    defs.get(def_id.0 as usize)
        .map(|d| d.generics.clone())
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
enum CallableArg {
    Named(DefId),
    Forwarded(DefId, usize),
    Closure(ClosureInfo),
}

impl CallableArg {
    fn key_part(&self) -> String {
        match self {
            CallableArg::Named(d) => format!("fn{}", d.0),
            CallableArg::Forwarded(d, n) => format!("forward{}_{}", d.0, n),
            CallableArg::Closure(c) => format!("cl{}_{}", c.module, c.node.0),
        }
    }
}

struct InstantiationRequest {
    key: String,
    def_id: DefId,
    args: Vec<GenericArg>,
    callables: Vec<(u32, CallableArg)>,
    suffix: String,
}

struct PendingCallMeta {
    key: String,
    module: usize,
    node: NodeId,
}

#[derive(Clone, Debug)]
struct CaptureInfo {
    local: LocalId,
    ty: Ty,
}

#[derive(Clone, Debug)]
struct ClosureInfo {
    module: usize,
    node: NodeId,
    params: Vec<(String, Ty)>,
    ret: Ty,
    captures: Vec<CaptureInfo>,
    generic_scope: Vec<(String, GenericBinding)>,
}

impl Sema {
    fn ty_has_unresolved_own(&self, ty: &Ty, owner: DefId) -> bool {
        fn rec(ty: &Ty, owner: DefId) -> bool {
            match ty.strip_refined() {
                Ty::TypeParam { owner: o, .. } => *o == owner,
                Ty::Ref { inner, .. } | Ty::Slice { inner, .. } | Ty::Optional(inner)
                | Ty::Handle(inner) | Ty::Pool(inner) | Ty::Queue(inner)
                | Ty::Sender(inner) | Ty::Receiver(inner) => rec(inner, owner),
                Ty::Array { elem, len } => rec(elem, owner) || const_has_owner_param(len, owner),
                Ty::ArraySeq { elem, kind } => {
                    rec(elem, owner)
                        || matches!(kind, SeqKindTy::Bounded(Some(c)) if const_has_owner_param(c, owner))
                }
                Ty::ErrorUnion(a, b) => rec(a, owner) || rec(b, owner),
                Ty::Tuple(ts) => ts.iter().any(|t| rec(t, owner)),
                Ty::Struct { args, .. } | Ty::Enum { args, .. } => args.iter().any(|a| match a {
                    GenericArg::Type(t) => rec(t, owner),
                    GenericArg::Const(c) => const_has_owner_param(c, owner),
                }),
                Ty::Fn { params, ret } => params.iter().any(|t| rec(t, owner)) || rec(ret, owner),
                _ => false,
            }
        }
        fn const_has_owner_param(c: &ConstVal, owner: DefId) -> bool {
            match c {
                ConstVal::Param { owner: o, .. } => *o == owner,
                ConstVal::Lit(_) => false,
                ConstVal::Unary { expr, .. } => const_has_owner_param(expr, owner),
                ConstVal::Binary { lhs, rhs, .. }
                | ConstVal::MinMax { lhs, rhs, .. } => {
                    const_has_owner_param(lhs, owner) || const_has_owner_param(rhs, owner)
                }
            }
        }
        rec(ty, owner)
    }

    fn ty_has_type_param(ty: &Ty) -> bool {
        match ty.strip_refined() {
            Ty::TypeParam { .. } => true,
            Ty::Ref { inner, .. } | Ty::Slice { inner, .. } | Ty::Optional(inner)
            | Ty::Handle(inner) | Ty::Pool(inner) | Ty::Queue(inner)
            | Ty::Sender(inner) | Ty::Receiver(inner) => Self::ty_has_type_param(inner),
            Ty::Array { elem, len } => Self::ty_has_type_param(elem) || len.has_param(),
            Ty::ArraySeq { elem, kind } => {
                Self::ty_has_type_param(elem)
                    || matches!(kind, SeqKindTy::Bounded(Some(c)) if c.has_param())
            }
            Ty::ErrorUnion(a, b) => Self::ty_has_type_param(a) || Self::ty_has_type_param(b),
            Ty::Tuple(ts) => ts.iter().any(Self::ty_has_type_param),
            Ty::Struct { args, .. } | Ty::Enum { args, .. } => args.iter().any(|a| match a {
                GenericArg::Type(t) => Self::ty_has_type_param(t),
                GenericArg::Const(c) => c.has_param(),
            }),
            Ty::Fn { params, ret } => {
                params.iter().any(Self::ty_has_type_param) || Self::ty_has_type_param(ret)
            }
            _ => false,
        }
    }

    fn fn_sig_matches(&self, actual: &Ty, expected: &Ty) -> bool {
        match (actual.strip_refined(), expected.strip_refined()) {
            (Ty::Fn { params: ap, ret: ar }, Ty::Fn { params: ep, ret: er }) => {
                ap.len() == ep.len()
                    && ap.iter().zip(ep).all(|(a, e)| a.strip_refined() == e.strip_refined())
                    && (ar.strip_refined() == er.strip_refined()
                        || self.can_coerce(ar, er))
            }
            _ => false,
        }
    }

    fn callable_generic_index(&self, def_id: DefId, param_ty: &Ty) -> Option<u32> {
        if let Ty::TypeParam { owner, index, .. } = param_ty.strip_refined() {
            if *owner == def_id {
                if let Some(g) = self.defs[def_id.0 as usize].generics.get(*index as usize) {
                    if matches!(g.kind, GenericParamKindInfo::Type { bound: Some(Ty::Fn { .. }) }) {
                        return Some(*index);
                    }
                }
            }
        }
        None
    }

    fn check_generic_function_call(
        &mut self,
        ctx: &mut FnCtx,
        call_node: NodeId,
        _callee_node: NodeId,
        def_id: DefId,
        explicit_nodes: &[NodeId],
        args: &[NodeId],
        _expected: &Option<Ty>,
        span: Span,
    ) -> Ty {
        let module = ctx.module;
        let def = self.def_clone(def_id);
        let DefKind::Fn(template) = def.kind.clone() else { return Ty::Error };
        let gens = def.generics.clone();
        if args.len() != template.params.len() {
            self.err_pub(
                "E1006",
                format!(
                    "function `{}` expects {} argument{}, found {}",
                    template.name,
                    template.params.len(),
                    if template.params.len() == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            );
        }
        if explicit_nodes.len() > gens.len() {
            self.err_pub(
                "E1006",
                format!(
                    "function `{}` expects {} generic argument(s), found {}",
                    template.name,
                    gens.len(),
                    explicit_nodes.len()
                ),
                span,
            );
        }
        let mut bindings: Vec<Option<GenericArg>> = vec![None; gens.len()];
        let before_explicit = self.diagnostics.len();
        if !explicit_nodes.is_empty() && explicit_nodes.len() <= gens.len() {
            let saved = self.enter_fragment_scope(ctx);
            let resolved = self.resolve_generic_args(module, &gens, explicit_nodes, span);
            self.fragment_locals = saved;
            for (i, a) in resolved.into_iter().enumerate() {
                bindings[i] = Some(a);
            }
        }

        // Preserve normal argument type diagnostics without cascading new
        // length/range errors from already rejected explicit constants.
        let explicit_ok = self.diagnostics.len() == before_explicit;
        let mut actual_tys: Vec<Option<Ty>> = vec![None; args.len()];
        let mut closure_infos: Vec<Option<ClosureInfo>> = vec![None; args.len()];
        let mut forwarded = vec![None; args.len()];
        let mut callable_indices: Vec<Option<u32>> = vec![None; args.len()];
        for (i, p) in template.params.iter().enumerate() {
            if i < args.len() {
                if let Some(gi) = self.callable_generic_index(def_id, &p.ty) {
                    callable_indices[i] = Some(gi);
                }
            }
        }

        // Pass A: normal arguments (including named function items).
        for (i, &arg) in args.iter().enumerate() {
            let param = match template.params.get(i) {
                Some(p) => p,
                None => {
                    let _ = self.check_expr(ctx, arg, None);
                    continue;
                }
            };
            let is_closure_arg = matches!(
                self.loaded.modules[module].ast.expr(arg),
                ExprKind::Closure { .. }
            );
            if callable_indices[i].is_some() && is_closure_arg {
                continue;
            }
            if let Some(gi) = callable_indices[i] {
                if let ExprKind::Path { qual, .. } = self.loaded.modules[module].ast.expr(arg) {
                    if qual.len() == 1 {
                        if let Some(sub) = self.lookup_callable_subst(&qual[0].text) {
                            let DefKind::Fn(f) = &self.defs[sub.def.0 as usize].kind else { unreachable!() };
                            let ty = Ty::Fn {
                                params: f.params[..f.params.len() - sub.forward_capture_locals.len()]
                                    .iter().map(|p| p.ty.clone()).collect(),
                                ret: Box::new(f.ret.clone()),
                            };
                            if let GenericParamKindInfo::Type { bound: Some(b) } = &gens[gi as usize].kind {
                                self.unify_generic_param(def_id, b, &ty, &mut bindings);
                            }
                            bindings[gi as usize] = Some(GenericArg::Type(ty.clone()));
                            actual_tys[i] = Some(ty);
                            forwarded[i] = Some(sub);
                            continue;
                        }
                    }
                }
            }
            let arg_template = self.bindings_to_args(def_id, &bindings);
            let pty = subst_ty(&param.ty, def_id, &arg_template);
            let exp_opt = if self.ty_has_unresolved_own(&pty, def_id) {
                None
            } else {
                Some(pty)
            };
            let at = self.check_expr(ctx, arg, exp_opt);
            let at = self.finalize_pub(module, arg, &at);
            self.unify_generic_param(def_id, &param.ty, &at, &mut bindings);
            if let Some(gi) = callable_indices[i] {
                if let Some(GenericParamKindInfo::Type { bound: Some(bound) }) =
                    gens.get(gi as usize).map(|g| &g.kind)
                {
                    self.unify_generic_param(def_id, bound, &at, &mut bindings);
                    bindings[gi as usize] = Some(GenericArg::Type(at.clone()));
                }
            }
            actual_tys[i] = Some(at);
        }

        // Use the expected result type to seed remaining generic bindings before
        // checking closures, so closure results can infer from the expected type.
        if let Some(exp) = _expected.as_ref() {
            if bindings.iter().any(|b| b.is_none()) {
                let exp_c = exp.strip_refined().clone();
                self.unify_generic_param(def_id, &template.ret, &exp_c, &mut bindings);
            }
        }

        // Pass B: closure arguments to function-bound generic parameters.
        for (i, &arg) in args.iter().enumerate() {
            let Some(gi) = callable_indices[i] else { continue };
            let (params, body) = match self.loaded.modules[module].ast.expr(arg).clone() {
                ExprKind::Closure { params, body } => (params, body),
                _ => continue,
            };
            let bound_template = match &gens[gi as usize].kind {
                GenericParamKindInfo::Type { bound: Some(b) } => b.clone(),
                _ => Ty::Error,
            };
            let current = self.bindings_to_args(def_id, &bindings);
            let bound = subst_ty(&bound_template, def_id, &current);
            let (ft, info) = self.check_closure_expr(ctx, arg, &params, body, Some(&bound), span);
            self.unify_generic_param(def_id, &bound_template, &ft, &mut bindings);
            bindings[gi as usize] = Some(GenericArg::Type(ft.clone()));
            actual_tys[i] = Some(ft);
            closure_infos[i] = Some(info);
        }

        if let Some(exp) = _expected.as_ref() {
            if bindings.iter().any(|b| b.is_none()) {
                let exp_c = exp.strip_refined().clone();
                self.unify_generic_param(def_id, &template.ret, &exp_c, &mut bindings);
            }
        }
        if !self.validate_generic_bindings(module, def_id, &bindings, explicit_nodes.len(), span) {
            self.set_node_generic_args(module, call_node, self.bindings_to_args(def_id, &bindings));
            return Ty::Error;
        }
        let final_args = self.bindings_to_args(def_id, &bindings);
        let mut callables: Vec<(u32, CallableArg)> = Vec::new();
        let mut drop_args: Vec<u32> = Vec::new();
        let mut capture_locals: Vec<LocalId> = Vec::new();
        let mut forwarded_locals = Vec::new();
        let mut callable_error = false;
        for (i, &arg) in args.iter().enumerate() {
            let Some(param) = template.params.get(i) else { continue };
            let final_param_ty = subst_ty(&param.ty, def_id, &final_args);
            if explicit_ok { self.validate_instantiated_lengths(&final_param_ty, span); }
            let actual = actual_tys[i]
                .clone()
                .or_else(|| self.module_infos[module].node_types.get(arg.0 as usize).cloned())
                .unwrap_or(Ty::Error);
            if callable_indices[i].is_some() {
                let gi = callable_indices[i].unwrap() as usize;
                let expected_bound = match &gens[gi].kind {
                    GenericParamKindInfo::Type { bound: Some(b) } => {
                        subst_ty(b, def_id, &final_args)
                    }
                    _ => Ty::Fn { params: Vec::new(), ret: Box::new(Ty::Unit) },
                };
                // A callable parameter can be passed on to another HOF. The
                // specialized body above supplies its direct target and captures.
                let bound = fn_bound_of_ty(&self.defs, &actual);
                if !self.fn_sig_matches(bound.as_ref().unwrap_or(&actual), &expected_bound) {
                    let sp = self.span_of(module, arg);
                    let e = self.ty_string(&expected_bound);
                    let a = self.ty_string(&actual);
                    self.err_pub(
                        "E1004",
                        format!("callable argument type mismatch: expected `{}`, found `{}`", e, a),
                        sp,
                    );
                    callable_error = true;
                }
                if bound.is_some() {
                    // The enclosing generic template has no concrete target yet.
                    continue;
                } else if let Some(sub) = forwarded[i].take() {
                    callables.push((i as u32, CallableArg::Forwarded(sub.def, sub.forward_capture_locals.len())));
                    forwarded_locals.extend(sub.forward_capture_locals);
                    drop_args.push(i as u32);
                } else if let Some(info) = closure_infos[i].take() {
                    for c in &info.captures {
                        capture_locals.push(c.local);
                    }
                    callables.push((i as u32, CallableArg::Closure(info)));
                    drop_args.push(i as u32);
                } else {
                    let res = self.module_infos[module].resolutions[arg.0 as usize];
                    match res {
                        Resolution::Def(fn_def)
                            if matches!(self.defs[fn_def.0 as usize].kind, DefKind::Fn(_)) =>
                        {
                            callables.push((i as u32, CallableArg::Named(fn_def)));
                            drop_args.push(i as u32);
                        }
                        _ => {
                            let sp = self.span_of(module, arg);
                            self.err_pub(
                                "E0601",
                                "callable argument must be a named function or closure",
                                sp,
                            );
                            callable_error = true;
                        }
                    }
                }
            } else {
                if matches!(actual.strip_refined(), Ty::Fn { .. }) {
                    let sp = self.span_of(module, arg);
                    self.err_pub(
                        "E0601",
                        "function value cannot escape into a non-generic parameter",
                        sp,
                    );
                    continue;
                }
                if !self.coerce_pub(ctx, arg, &actual, &final_param_ty) {
                    let sp = self.span_of(module, arg);
                    self.mismatch(sp, &final_param_ty, &actual);
                }
            }
        }
        let ret = subst_ty(&template.ret, def_id, &final_args);
        if explicit_ok { self.validate_instantiated_lengths(&ret, span); }
        self.set_node_generic_args(module, call_node, final_args.clone());
        if callable_error {
            return Ty::Error;
        }
        if callable_indices.iter().any(|x| x.is_some()) {
            // Make sure callables with no recorded identity still fail gracefully.
            let callable_params = callable_indices.iter().filter(|x| x.is_some()).count();
            if callables.len() < callable_params && Self::args_are_concrete(&final_args) {
                return Ty::Error;
            }
        }
        // A closure body is cloned and rechecked with its actual capture
        // parameters. Queue nested calls only in that final body, otherwise
        // each level of nested callbacks doubles the specialization work.
        if ctx.capture_outer.is_some() {
            return ret;
        }
        self.queue_generic_call_meta(
            module,
            call_node,
            def_id,
            final_args,
            callables,
            drop_args,
            capture_locals,
            forwarded_locals,
        );
        ret
    }

    fn note_capture(&mut self, ctx: &mut FnCtx, local: LocalId) {
        if let Some(outer) = ctx.capture_outer.as_mut() {
            if outer.outer_ids.contains(&local)
                && !outer.captures.iter().any(|c| c.local == local)
            {
                let info = self.local_info(local).clone();
                outer.captures.push(CaptureRecord { local, ty: info.ty });
            }
        }
    }

    fn check_closure_expr(
        &mut self,
        ctx: &mut FnCtx,
        closure_node: NodeId,
        params: &[NodeId],
        body: NodeId,
        expected: Option<&Ty>,
        span: Span,
    ) -> (Ty, ClosureInfo) {
        let module = ctx.module;
        let exp_fn = expected.and_then(|t| match t.strip_refined() {
            Ty::Fn { .. } => Some(t.clone()),
            Ty::TypeParam { .. } => fn_bound_of_ty(&self.defs, t),
            _ => None,
        });
        let (exp_params, exp_ret) = match exp_fn.as_ref().map(|t| t.strip_refined().clone()) {
            Some(Ty::Fn { params, ret }) => (Some(params), Some(*ret)),
            _ => (None, None),
        };
        let mut outer_ids = std::collections::HashSet::new();
        for sc in &ctx.scopes {
            for &id in sc.values() {
                outer_ids.insert(id);
            }
        }
        let mut cctx = FnCtx::new(module, closure_node, exp_ret.clone().unwrap_or(Ty::Error));
        cctx.scopes = ctx.scopes.clone();
        cctx.capture_outer = Some(CaptureOuter { outer_ids, captures: Vec::new() });
        cctx.purity = ctx.purity;
        cctx.in_assert = ctx.in_assert;
        cctx.scopes.push(HashMap::new());
        if let Some(eps) = &exp_params {
            if eps.len() != params.len() {
                self.err_pub(
                    "E1006",
                    format!(
                        "closure expects {} parameter(s), found {}",
                        eps.len(),
                        params.len()
                    ),
                    span,
                );
            }
        }
        let mut closure_params: Vec<(String, Ty)> = Vec::new();
        for (i, &pn) in params.iter().enumerate() {
            let cp = match self.loaded.modules[module].ast.kind(pn).clone() {
                NodeKind::ClosureParam(cp) => cp,
                _ => continue,
            };
            let annotated = cp.ty.map(|t| self.resolve_type_pub(module, t));
            let expected_ty = exp_params.as_ref().and_then(|p| p.get(i).cloned());
            let ty = match (annotated.clone(), expected_ty.clone()) {
                (Some(a), Some(e)) => {
                    if !self.can_coerce_pub(&a, &e) && !self.can_coerce_pub(&e, &a) {
                        self.mismatch(cp.span, &e, &a);
                    }
                    e
                }
                (Some(a), None) => a,
                (None, Some(e)) => e,
                (None, None) => {
                    self.err_pub(
                        "E1006",
                        format!(
                            "cannot infer type of closure parameter `{}`; add a type annotation or expected function type",
                            cp.name.text
                        ),
                        cp.span,
                    );
                    Ty::Error
                }
            };
            let local = self.new_local(
                module,
                Some(closure_node),
                cp.name.text.clone(),
                ty.clone(),
                false,
                false,
                cp.span,
            );
            cctx.scopes.last_mut().unwrap().insert(cp.name.text.clone(), local);
            closure_params.push((cp.name.text.clone(), ty));
        }
        let exp_ret_flex = exp_ret.as_ref().filter(|r| !Self::ty_has_type_param(r));
        if cctx.ret == Ty::Error {
            if let Some(er) = exp_ret_flex {
                cctx.ret = er.clone();
            }
        }
        let body_ty = if let Some(er) = exp_ret_flex {
            let t = self.check_expr(&mut cctx, body, Some(er.clone()));
            let t = self.finalize_pub(module, body, &t);
            let explicit_return_block = match self.loaded.modules[module].ast.kind(body) {
                NodeKind::Expr(ExprKind::Block(bid)) => {
                    let no_tail = self.loaded.modules[module]
                        .ast
                        .block(*bid)
                        .map(|b| b.tail.is_none())
                        .unwrap_or(false);
                    no_tail && ast_contains_return(&self.loaded.modules[module].ast, body)
                }
                _ => false,
            };
            if !self.coerce_pub(&mut cctx, body, &t, er) && !explicit_return_block {
                let sp = self.span_of(module, body);
                self.mismatch(sp, er, &t);
            }
            er.clone()
        } else {
            let t = self.check_expr(&mut cctx, body, None);
            let t = self.finalize_pub(module, body, &t);
            cctx.ret = t.clone();
            t
        };
        let fn_ty = Ty::Fn {
            params: closure_params.iter().map(|(_, t)| t.clone()).collect(),
            ret: Box::new(body_ty.clone()),
        };
        self.set_expr_ty(module, closure_node, fn_ty.clone());
        let captures: Vec<CaptureInfo> = cctx
            .capture_outer
            .take()
            .map(|o| {
                o.captures
                    .into_iter()
                    .map(|c| CaptureInfo { local: c.local, ty: c.ty })
                    .collect()
            })
            .unwrap_or_default();
        for c in &captures {
            self.note_capture(ctx, c.local);
        }
        let generic_scope = self.generic_scope.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        (fn_ty, ClosureInfo {
            module,
            node: closure_node,
            params: closure_params,
            ret: body_ty,
            captures,
            generic_scope,
        })
    }
}

impl Sema {
    fn callable_value_kind(&self, module: usize, node: NodeId, ty: &Ty) -> bool {
        if matches!(ty.strip_refined(), Ty::Fn { .. }) {
            return true;
        }
        if let Ty::TypeParam { .. } = ty.strip_refined() {
            if fn_bound_of_ty(&self.defs, ty).is_some() {
                return true;
            }
        }
        matches!(
            self.loaded.modules[module].ast.kind(node),
            NodeKind::Expr(ExprKind::Closure { .. })
        )
    }

    fn reject_escaping_callable(
        &mut self,
        module: usize,
        node: NodeId,
        ty: &Ty,
        dest: &str,
    ) -> bool {
        if !self.callable_value_kind(module, node, ty) {
            return false;
        }
        let span = self.loaded.modules[module].ast.span(node);
        let msg = format!("function value cannot escape into {}", dest);
        let d = Diagnostic::error("E0601", msg, span)
            .primary_label(
                span,
                "closure cannot be bound to a variable, stored in data, or returned",
            )
            .note("in Levy v1, closures are compile-time-only arguments to generic `[F: fn(...)]` parameters")
            .help("pass the closure directly to a generic helper, or replace dynamic dispatch with an `enum` + `match`");
        self.diagnostics.push(d);
        true
    }

    fn pattern_let_name(&self, module: usize, pat: NodeId) -> Option<String> {
        match self.loaded.modules[module].ast.pattern(pat) {
            Some(PatternKind::Path { qual, variant: None, sub: PatternSub::None })
                if qual.len() == 1 =>
            {
                Some(qual[0].text.clone())
            }
            _ => None,
        }
    }
}


fn ast_contains_return(ast: &Ast, node: NodeId) -> bool {
    match ast.kind(node) {
        NodeKind::Block(b) => {
            b.stmts.iter().any(|&s| ast_contains_return(ast, s))
                || b.tail.map(|t| ast_contains_return(ast, t)).unwrap_or(false)
        }
        NodeKind::Stmt(st) => match st {
            StmtKind::Let { init, .. } => init.map(|i| ast_contains_return(ast, i)).unwrap_or(false),
            StmtKind::Defer { body, .. } => ast_contains_return(ast, *body),
            StmtKind::Guard { kind, .. } => match kind {
                GuardKind::Let { expr, else_block, .. } => {
                    ast_contains_return(ast, *expr) || ast_contains_return(ast, *else_block)
                }
                GuardKind::Expr { cond, else_block, .. } => {
                    ast_contains_return(ast, *cond)
                        || else_block.map(|e| ast_contains_return(ast, e)).unwrap_or(false)
                }
            },
            StmtKind::Assert { cond, .. } => ast_contains_return(ast, *cond),
            StmtKind::Assign { rhs, .. } => ast_contains_return(ast, *rhs),
            StmtKind::Expr { expr, .. } => ast_contains_return(ast, *expr),
        },
        NodeKind::Expr(ex) => match ex {
            ExprKind::Return(_) => true,
            ExprKind::Closure { .. } => false,
            ExprKind::Block(b) => ast_contains_return(ast, *b),
            ExprKind::If { cond, then_block, else_branch, .. } => {
                ast_contains_return(ast, *cond)
                    || ast_contains_return(ast, *then_block)
                    || else_branch.map(|e| ast_contains_return(ast, e)).unwrap_or(false)
            }
            ExprKind::Match { scrut, arms } => {
                ast_contains_return(ast, *scrut)
                    || arms.iter().any(|&a| match ast.kind(a) {
                        NodeKind::MatchArm(arm) => {
                            arm.guard.map(|g| ast_contains_return(ast, g)).unwrap_or(false)
                                || ast_contains_return(ast, arm.body)
                        }
                        _ => false,
                    })
            }
            ExprKind::While { cond, body, .. } => {
                ast_contains_return(ast, *cond) || ast_contains_return(ast, *body)
            }
            ExprKind::For { iter, body, .. } => {
                ast_contains_return(ast, *iter) || ast_contains_return(ast, *body)
            }
            ExprKind::Loop { body } => ast_contains_return(ast, *body),
            ExprKind::Call { callee, args } => {
                ast_contains_return(ast, *callee)
                    || args.iter().any(|&a| ast_contains_return(ast, a))
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                ast_contains_return(ast, *lhs) || ast_contains_return(ast, *rhs)
            }
            ExprKind::Unary { expr, .. }
            | ExprKind::Cast { expr, .. }
            | ExprKind::Try(expr)
            | ExprKind::Bang(expr)
            | ExprKind::Field { base: expr, .. }
            | ExprKind::TupleIndex { base: expr, .. }
            | ExprKind::Slice { base: expr, .. } => ast_contains_return(ast, *expr),
            ExprKind::Index { base, index } => {
                ast_contains_return(ast, *base) || ast_contains_return(ast, *index)
            }
            ExprKind::Tuple(es) => es.iter().any(|&e| ast_contains_return(ast, e)),
            ExprKind::ArrayLit(ArrayElems::List(es)) => {
                es.iter().any(|&e| ast_contains_return(ast, e))
            }
            ExprKind::ArrayLit(ArrayElems::Repeat(v, c)) => {
                ast_contains_return(ast, *v) || ast_contains_return(ast, *c)
            }
            ExprKind::StructLit { fields, .. } => fields.iter().any(|&f| match ast.kind(f) {
                NodeKind::FieldInit(fi) => ast_contains_return(ast, fi.value),
                _ => false,
            }),
            ExprKind::Builtin(Builtin::Copy(e)) => ast_contains_return(ast, *e),
            ExprKind::Builtin(Builtin::Spawn { args, .. }) => {
                args.iter().any(|&a| ast_contains_return(ast, a))
            }
            ExprKind::TypeApply { base, .. } => ast_contains_return(ast, *base),
            ExprKind::Quant { lo, hi, body, .. } => {
                ast_contains_return(ast, *lo)
                    || ast_contains_return(ast, *hi)
                    || ast_contains_return(ast, *body)
            }
            ExprKind::Bail { expr, .. } | ExprKind::Break(Some(expr)) => {
                ast_contains_return(ast, *expr)
            }
            _ => false,
        },
        _ => false,
    }
}
