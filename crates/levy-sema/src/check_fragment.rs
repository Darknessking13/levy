// Included from check.rs.
//
// M12 type-level decidable-fragment adapter: resolves names, `len`, `sizeof`,
// and non-recursive `pure`/`spec` calls, and evaluates integer/boolean
// expressions with exact-width two's-complement semantics from `fragment.rs`.

use crate::fragment::{eval_binary, eval_unary, FragInt, FragValue};

#[derive(Clone, Debug)]
pub(crate) enum FragAtom {
    Int(ConstVal),
    Bool(bool),
}

#[derive(Clone, Debug)]
pub(crate) struct FragLocalVal {
    pub ty: Ty,
    pub atom: Option<FragAtom>,
}

#[derive(Clone, Debug)]
pub(crate) struct FragEnv {
    pub module: usize,
    pub locals: HashMap<String, FragLocalVal>,
    pub visiting: HashSet<DefId>,
    pub depth: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct FragAnalysis {
    pub ty: Ty,
    pub atom: Option<FragAtom>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FragErrorKind {
    NotFragment,
    NonConstant,
    TypeMismatch,
    DivisionByZero,
    RecursiveCall,
    UnknownName,
    Nonlinear,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(crate) struct FragError {
    pub kind: FragErrorKind,
    pub span: Span,
}

impl FragError {
    fn new(kind: FragErrorKind, span: Span) -> Self {
        FragError { kind, span }
    }
}

impl Sema {
    fn frag_int_ty(t: &Ty) -> Option<IntTy> {
        match t.strip_refined() {
            Ty::Int(i) => Some(*i),
            _ => None,
        }
    }

    fn frag_default_lit_ty(v: i128) -> Option<IntTy> {
        if IntTy::I32.fits(v) {
            Some(IntTy::I32)
        } else if IntTy::U32.fits(v) {
            Some(IntTy::U32)
        } else if IntTy::I64.fits(v) {
            Some(IntTy::I64)
        } else if IntTy::U64.fits(v) {
            Some(IntTy::U64)
        } else {
            None
        }
    }

    fn frag_is_literalish(&self, module: usize, node: NodeId) -> bool {
        match self.loaded.modules[module].ast.kind(node) {
            NodeKind::Expr(ExprKind::IntLit { .. }) => true,
            NodeKind::Expr(ExprKind::Unary { op: UnaryOp::Neg, expr }) => {
                self.frag_is_literalish(module, *expr)
            }
            NodeKind::Expr(ExprKind::Binary { lhs, rhs, .. }) => {
                self.frag_is_literalish(module, *lhs) && self.frag_is_literalish(module, *rhs)
            }
            _ => false,
        }
    }

    fn frag_eval_int_bin(
        &mut self,
        op: BinOp,
        ty: IntTy,
        a: &ConstVal,
        b: &ConstVal,
        span: Span,
    ) -> Result<Option<FragAtom>, FragError> {
        if matches!(op, BinOp::Div | BinOp::Rem) {
            if b.eval() == Some(0) {
                return Err(FragError::new(FragErrorKind::DivisionByZero, span));
            }
        }
        let av = a.eval();
        let bv = b.eval();
        if let (Some(av), Some(bv)) = (av, bv) {
            let fa = FragValue::Int(FragInt::from_i128(ty, av));
            let fb = FragValue::Int(FragInt::from_i128(ty, bv));
            let r = eval_binary(op, fa, fb)
                .map_err(|e| {
                    let k = match e {
                        crate::fragment::FragEvalError::DivisionByZero => FragErrorKind::DivisionByZero,
                        _ => FragErrorKind::TypeMismatch,
                    };
                    FragError::new(k, span)
                })?;
            match r {
                FragValue::Int(i) => Ok(Some(FragAtom::Int(ConstVal::Lit(i.to_i128())))),
                FragValue::Bool(b) => Ok(Some(FragAtom::Bool(b))),
            }
        } else {
            let wrapped = ConstVal::Binary {
                op,
                ty,
                lhs: Box::new(a.clone()),
                rhs: Box::new(b.clone()),
            };
            Ok(Some(FragAtom::Int(wrapped)))
        }
    }

    fn frag_eval_int_cmp(
        &mut self,
        op: BinOp,
        ty: IntTy,
        a: &ConstVal,
        b: &ConstVal,
    ) -> Option<FragAtom> {
        let av = a.eval()?;
        let bv = b.eval()?;
        let fa = FragValue::Int(FragInt::from_i128(ty, av));
        let fb = FragValue::Int(FragInt::from_i128(ty, bv));
        match eval_binary(op, fa, fb).ok()? {
            FragValue::Bool(v) => Some(FragAtom::Bool(v)),
            _ => None,
        }
    }

    fn fragment_lookup_def(&self, module: usize, qual: &[Name]) -> Option<DefId> {
        if qual.is_empty() {
            return None;
        }
        if qual.len() == 1 {
            let name = &qual[0].text;
            if let Some(&id) = self.module_scopes[module].own.get(name) {
                return Some(id);
            }
            if let Some(ScopeItem::Def(id)) = self.module_scopes[module].imported_items.get(name) {
                return Some(*id);
            }
            return None;
        }
        let modpath: Vec<String> = qual[..qual.len() - 1]
            .iter()
            .map(|n| n.text.clone())
            .collect();
        let target = self.module_scopes[module]
            .modules
            .get(&qual[0].text)
            .copied()
            .or_else(|| {
                self.loaded
                    .modules
                    .iter()
                    .position(|m| m.module_path == modpath && !m.is_builtin_std)
            })?;
        let item = qual.last()?.text.as_str();
        let id = self.module_scopes[target].own.get(item).copied()?;
        let def = &self.defs[id.0 as usize];
        if def.module != module && !def.is_pub {
            return None;
        }
        Some(id)
    }

    fn frag_type_size(&mut self, ty: &Ty, span: Span, seen: &mut Vec<DefId>) -> Option<(u64, u64)> {
        let ty = ty.strip_refined();
        match ty {
            Ty::Unit | Ty::Never => Some((0, 1)),
            Ty::Bool => Some((1, 1)),
            Ty::Int(IntTy::I8) | Ty::Int(IntTy::U8) => Some((1, 1)),
            Ty::Int(IntTy::I16) | Ty::Int(IntTy::U16) => Some((2, 2)),
            Ty::Int(IntTy::I32) | Ty::Int(IntTy::U32) | Ty::Float(FloatTy::F32) => Some((4, 4)),
            Ty::Int(IntTy::I64) | Ty::Int(IntTy::U64)
            | Ty::Int(IntTy::Isize) | Ty::Int(IntTy::Usize)
            | Ty::Float(FloatTy::F64) | Ty::CPtr => Some((8, 8)),
            Ty::Ref { .. } | Ty::Queue(_) | Ty::Sender(_) | Ty::Receiver(_) | Ty::Thread => Some((8, 8)),
            Ty::Handle(_) => Some((16, 1)),
            Ty::Pool(_) => None,
            Ty::Slice { .. } => Some((16, 8)),
            Ty::ArraySeq { kind, .. } => match kind {
                SeqKindTy::Bounded(Some(cap)) => {
                    let capv = cap.eval().and_then(|v| u64::try_from(v).ok())?;
                    let (elem_size, _) = match ty {
                        Ty::ArraySeq { elem, .. } => self.frag_type_size(elem, span, seen)?,
                        _ => unreachable!(),
                    };
                    let len_size: u64 = if capv <= u8::MAX as u64 {
                        1
                    } else if capv <= u16::MAX as u64 {
                        2
                    } else if capv <= u32::MAX as u64 {
                        4
                    } else {
                        8
                    };
                    Some((len_size.saturating_add(elem_size.saturating_mul(capv)).max(1), 1))
                }
                _ => None,
            },
            Ty::Array { elem, len } => {
                let n = len.eval().and_then(|v| u64::try_from(v).ok())?;
                let (es, _) = self.frag_type_size(elem, span, seen)?;
                Some((es.saturating_mul(n).max(1), 1))
            }
            Ty::Tuple(ts) => {
                let mut total = 0u64;
                for t in ts {
                    let (s, _) = self.frag_type_size(t, span, seen)?;
                    total = total.saturating_add(s);
                }
                Some((total.max(1), 1))
            }
            Ty::Struct { def, args } => {
                if seen.contains(def) {
                    return None;
                }
                seen.push(*def);
                self.ensure_def_resolved(*def);
                let info = match self.def_clone(*def).kind {
                    DefKind::Struct(s) => s,
                    _ => {
                        seen.pop();
                        return None;
                    }
                };
                let fields = fields_with_args(&info.fields, *def, args);
                let mut total = 0u64;
                let mut max_align = 1u64;
                for f in &fields {
                    let (s, a) = match self.frag_type_size(&f.ty, span, seen) {
                        Some(v) => v,
                        None => {
                            seen.pop();
                            return None;
                        }
                    };
                    if info.is_extern {
                        let align = a.max(1);
                        total = if align <= 1 {
                            total
                        } else {
                            (total + align - 1) / align * align
                        };
                        max_align = max_align.max(align);
                    }
                    total = total.saturating_add(s);
                }
                if info.is_extern && max_align > 1 {
                    total = (total + max_align - 1) / max_align * max_align;
                }
                seen.pop();
                Some((total.max(1), if info.is_extern { max_align } else { 1 }))
            }
            Ty::Enum { def, args, .. } => {
                if seen.contains(def) {
                    return None;
                }
                seen.push(*def);
                self.ensure_def_resolved(*def);
                let info = match self.def_clone(*def).kind {
                    DefKind::Enum(e) => e,
                    _ => {
                        seen.pop();
                        return None;
                    }
                };
                let tag_size = if info.variants.len() <= 256 { 1u64 } else { 2u64 };
                let mut max_payload = 0u64;
                for v in variants_with_args(&info.variants, *def, args) {
                    let mut total = 0u64;
                    let mut field_count = 0usize;
                    match &v.kind {
                        VariantKindInfo::Unit => {}
                        VariantKindInfo::Tuple(ts) => {
                            field_count = ts.len();
                            for t in ts {
                                let (s, _) = match self.frag_type_size(t, v.span, seen) {
                                    Some(x) => x,
                                    None => {
                                        seen.pop();
                                        return None;
                                    }
                                };
                                total = total.saturating_add(s);
                            }
                        }
                        VariantKindInfo::Struct(fs) => {
                            field_count = fs.len();
                            for f in fs {
                                let (s, _) = match self.frag_type_size(&f.ty, f.span, seen) {
                                    Some(x) => x,
                                    None => {
                                        seen.pop();
                                        return None;
                                    }
                                };
                                total = total.saturating_add(s);
                            }
                        }
                    }
                    let payload = if field_count == 0 { 0 } else { total.max(1) };
                    max_payload = max_payload.max(payload);
                }
                seen.pop();
                Some(((tag_size + max_payload).max(1), 1))
            }
            // T@? uses the null handle in place of a separate tag.
            Ty::Optional(inner) if matches!(inner.strip_refined(), Ty::Handle(_)) => Some((16, 1)),
            Ty::Optional(inner) => {
                let (is, _) = self.frag_type_size(inner, span, seen)?;
                let has_payload = !matches!(inner.strip_refined(), Ty::Unit | Ty::Never) && is > 0;
                Some((if has_payload { 8 + is } else { 8 }, 1))
            }
            Ty::ErrorUnion(ok, err) => {
                let (os, _) = self.frag_type_size(ok, span, seen)?;
                let (es, _) = self.frag_type_size(err, span, seen)?;
                let has_ok = !matches!(ok.strip_refined(), Ty::Unit | Ty::Never) && os > 0;
                let has_err = !matches!(err.strip_refined(), Ty::Unit | Ty::Never) && es > 0;
                let payload = match (has_ok, has_err) {
                    (true, true) => os.max(es),
                    (true, false) => os,
                    (false, true) => es,
                    (false, false) => 0,
                };
                Some((if payload > 0 { 8 + payload } else { 8 }, 1))
            }
            Ty::Error | Ty::TypeParam { .. } | Ty::IntLit | Ty::Fn { .. } => None,
            Ty::Refined(_, _) => None,
        }
    }

    fn frag_analyze_expr(
        &mut self,
        module: usize,
        node: NodeId,
        expected: Option<&Ty>,
        env: &mut FragEnv,
    ) -> Result<FragAnalysis, FragError> {
        if env.depth > 96 {
            let sp = self.loaded.modules[module].ast.span(node);
            return Err(FragError::new(FragErrorKind::NonConstant, sp));
        }
        let ast = self.loaded.modules[module].ast.clone();
        let span = ast.span(node);
        let ek = match ast.kind(node).clone() {
            NodeKind::Expr(e) => e,
            _ => return Err(FragError::new(FragErrorKind::NotFragment, span)),
        };
        match ek {
            ExprKind::IntLit { .. } => {
                let v: i128 = match ast.kind(node) {
                    NodeKind::Expr(ExprKind::IntLit { value, .. }) => *value as i128,
                    _ => unreachable!(),
                };
                let chosen = if let Some(exp_ty) = expected.and_then(Self::frag_int_ty) {
                    if exp_ty.fits(v) {
                        exp_ty
                    } else {
                        return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                    }
                } else {
                    Self::frag_default_lit_ty(v)
                        .ok_or_else(|| FragError::new(FragErrorKind::TypeMismatch, span))?
                };
                Ok(FragAnalysis {
                    ty: Ty::Int(chosen),
                    atom: Some(FragAtom::Int(ConstVal::Lit(v))),
                })
            }
            ExprKind::BoolLit(b) => Ok(FragAnalysis {
                ty: Ty::Bool,
                atom: Some(FragAtom::Bool(b)),
            }),
            ExprKind::Path { qual, args } => {
                if !args.is_empty() {
                    return Err(FragError::new(FragErrorKind::NotFragment, span));
                }
                if qual.len() == 1 {
                    let name = &qual[0].text;
                    if let Some(local) = env.locals.get(name).cloned() {
                        return Ok(FragAnalysis { ty: local.ty, atom: local.atom });
                    }
                    if let Some(binding) = self.generic_scope.get(name).filter(|_| env.depth == 0).cloned() {
                        match binding {
                            GenericBinding::Const { owner, index, name, ty } => {
                                return Ok(FragAnalysis {
                                    ty: Ty::Int(ty),
                                    atom: Some(FragAtom::Int(ConstVal::Param {
                                        owner,
                                        index,
                                        name,
                                        ty,
                                    })),
                                });
                            }
                            GenericBinding::ConcreteConst(v, ty) => {
                                return Ok(FragAnalysis {
                                    ty: Ty::Int(ty),
                                    atom: Some(FragAtom::Int(v)),
                                });
                            }
                            _ => return Err(FragError::new(FragErrorKind::NotFragment, span)),
                        }
                    }
                }
                // Existing type-check resolution for already-checked bodies.
                if let Some(res) = self.module_infos[module].resolutions.get(node.0 as usize).copied() {
                    if let Resolution::Local(lid) = res {
                        if let Some(info) = self.locals.get(lid.0 as usize).cloned() {
                            let atom = env.locals.get(&info.name).and_then(|l| l.atom.clone());
                            return Ok(FragAnalysis { ty: info.ty, atom });
                        }
                    }
                }
                let def_id = self
                    .fragment_lookup_def(module, &qual)
                    .ok_or_else(|| FragError::new(FragErrorKind::UnknownName, span))?;
                self.ensure_def_resolved(def_id);
                let def = self.def_clone(def_id);
                let DefKind::Global(g) = def.kind else {
                    return Err(FragError::new(FragErrorKind::NotFragment, span));
                };
                if g.kind != BindingKind::Const {
                    return Err(FragError::new(FragErrorKind::NotFragment, span));
                }
                let init = g.init.ok_or_else(|| FragError::new(FragErrorKind::NonConstant, span))?;
                if env.visiting.contains(&def_id) {
                    return Err(FragError::new(FragErrorKind::RecursiveCall, span));
                }
                let annotated = g.ty.clone();
                let mut child = FragEnv {
                    module: def.module,
                    locals: HashMap::new(),
                    visiting: env.visiting.clone(),
                    depth: env.depth + 1,
                };
                child.visiting.insert(def_id);
                if let Some(ty @ Ty::Array { .. }) = annotated.as_ref().map(Ty::strip_refined) {
                    // `len` only needs the declared fixed type; the ordinary
                    // initializer checker validates the array elements.
                    return Ok(FragAnalysis { ty: ty.clone(), atom: None });
                }
                let init_expected = annotated.as_ref();
                let an = self.frag_analyze_expr(def.module, init, init_expected, &mut child)?;
                let out_ty = annotated.clone().unwrap_or_else(|| an.ty.clone());
                if let Some(want) = annotated.as_ref().and_then(Self::frag_int_ty) {
                    if let Some(FragAtom::Int(ConstVal::Lit(v))) = &an.atom {
                        if !want.fits(*v) {
                            return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                        }
                    }
                }
                Ok(FragAnalysis { ty: out_ty, atom: an.atom })
            }
            ExprKind::Unary { op, expr } => {
                if !matches!(op, UnaryOp::Neg | UnaryOp::Not) {
                    return Err(FragError::new(FragErrorKind::NotFragment, span));
                }
                if op == UnaryOp::Neg {
                    let inner_is_lit = matches!(
                        ast.kind(expr),
                        NodeKind::Expr(ExprKind::IntLit { .. })
                    );
                    if inner_is_lit {
                        let v = match ast.kind(expr) {
                            NodeKind::Expr(ExprKind::IntLit { value, .. }) => -(*value as i128),
                            _ => unreachable!(),
                        };
                        let chosen = if let Some(exp_ty) = expected.and_then(Self::frag_int_ty) {
                            if exp_ty.fits(v) {
                                exp_ty
                            } else {
                                return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                            }
                        } else {
                            Self::frag_default_lit_ty(v)
                                .ok_or_else(|| FragError::new(FragErrorKind::TypeMismatch, span))?
                        };
                        return Ok(FragAnalysis {
                            ty: Ty::Int(chosen),
                            atom: Some(FragAtom::Int(ConstVal::Lit(v))),
                        });
                    }
                }
                let child = self.frag_analyze_expr(module, expr, expected, env)?;
                match op {
                    UnaryOp::Neg => {
                        let ty = match child.ty.strip_refined() {
                            Ty::Int(i) => *i,
                            _ => return Err(FragError::new(FragErrorKind::TypeMismatch, span)),
                        };
                        let atom = match child.atom {
                            Some(FragAtom::Int(cv)) => {
                                let raw = cv.eval();
                                if let Some(v) = raw {
                                    let r = eval_unary(
                                        UnaryOp::Neg,
                                        FragValue::Int(FragInt::from_i128(ty, v)),
                                    )
                                    .map_err(|_| FragError::new(FragErrorKind::TypeMismatch, span))?;
                                    match r {
                                        FragValue::Int(i) => Some(FragAtom::Int(ConstVal::Lit(i.to_i128()))),
                                        _ => None,
                                    }
                                } else {
                                    Some(FragAtom::Int(ConstVal::Unary {
                                        op: UnaryOp::Neg,
                                        ty,
                                        expr: Box::new(cv),
                                    }))
                                }
                            }
                            _ => None,
                        };
                        Ok(FragAnalysis { ty: Ty::Int(ty), atom })
                    }
                    UnaryOp::Not => {
                        if !matches!(child.ty.strip_refined(), Ty::Bool) {
                            return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                        }
                        let atom = match child.atom {
                            Some(FragAtom::Bool(b)) => Some(FragAtom::Bool(!b)),
                            _ => None,
                        };
                        Ok(FragAnalysis { ty: Ty::Bool, atom })
                    }
                    _ => Err(FragError::new(FragErrorKind::NotFragment, span)),
                }
            }
            ExprKind::Binary { op, lhs, rhs, .. } => {
                const ALLOWED: &[BinOp] = &[
                    BinOp::Add,
                    BinOp::Sub,
                    BinOp::Mul,
                    BinOp::Div,
                    BinOp::Rem,
                    BinOp::Shl,
                    BinOp::Shr,
                    BinOp::Lt,
                    BinOp::Le,
                    BinOp::Gt,
                    BinOp::Ge,
                    BinOp::Eq,
                    BinOp::Ne,
                    BinOp::And,
                    BinOp::Or,
                ];
                if !ALLOWED.contains(&op) {
                    return Err(FragError::new(FragErrorKind::NotFragment, span));
                }
                if matches!(op, BinOp::And | BinOp::Or) {
                    let lt = self.frag_analyze_expr(module, lhs, Some(&Ty::Bool), env)?;
                    if !matches!(lt.ty.strip_refined(), Ty::Bool) {
                        return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                    }
                    let rt = self.frag_analyze_expr(module, rhs, Some(&Ty::Bool), env)?;
                    if !matches!(rt.ty.strip_refined(), Ty::Bool) {
                        return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                    }
                    let atom = match (lt.atom, rt.atom) {
                        (Some(FragAtom::Bool(a)), Some(FragAtom::Bool(b))) => Some(FragAtom::Bool(
                            if op == BinOp::And { a && b } else { a || b },
                        )),
                        _ => None,
                    };
                    return Ok(FragAnalysis { ty: Ty::Bool, atom });
                }
                let lhs_lit = self.frag_is_literalish(module, lhs);
                let rhs_lit = self.frag_is_literalish(module, rhs);
                let hint_ty = match expected.map(|t| t.strip_refined()) {
                    Some(Ty::Int(i)) => Some(Ty::Int(*i)),
                    _ => None,
                };
                let lt;
                let rt;
                if lhs_lit && rhs_lit {
                    lt = self.frag_analyze_expr(module, lhs, hint_ty.as_ref(), env)?;
                    rt = self.frag_analyze_expr(module, rhs, Some(&lt.ty), env)?;
                } else if lhs_lit && !rhs_lit {
                    rt = self.frag_analyze_expr(module, rhs, None, env)?;
                    let hint = if rt.ty.is_numeric() { Some(rt.ty.clone()) } else { None };
                    lt = self.frag_analyze_expr(module, lhs, hint.as_ref(), env)?;
                } else if rhs_lit && !lhs_lit {
                    lt = self.frag_analyze_expr(module, lhs, None, env)?;
                    let hint = if lt.ty.is_numeric() { Some(lt.ty.clone()) } else { None };
                    rt = self.frag_analyze_expr(module, rhs, hint.as_ref(), env)?;
                } else {
                    lt = self.frag_analyze_expr(module, lhs, None, env)?;
                    rt = self.frag_analyze_expr(module, rhs, None, env)?;
                }
                let is_cmp = matches!(
                    op,
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
                );
                let is_arith = matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Rem
                        | BinOp::Shl
                        | BinOp::Shr
                );
                if matches!(op, BinOp::And | BinOp::Or) {
                    unreachable!();
                }
                if is_arith || is_cmp {
                    match (lt.ty.strip_refined(), rt.ty.strip_refined()) {
                        (Ty::Int(a), Ty::Int(b)) => {
                            if a != b {
                                return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                            }
                            let ty = *a;
                            if is_cmp {
                                let atom = match (&lt.atom, &rt.atom) {
                                    (Some(FragAtom::Int(x)), Some(FragAtom::Int(y))) => {
                                        self.frag_eval_int_cmp(op, ty, x, y)
                                    }
                                    _ => None,
                                };
                                return Ok(FragAnalysis { ty: Ty::Bool, atom });
                            }
                            if matches!(op, BinOp::Mul | BinOp::Shl | BinOp::Shr) {
                                // Any `Some` atom is a compile-time type-level
                                // value (literal, const global, const generic
                                // parameter or symbolic combination thereof).
                                // Runtime value parameters/bound vars have no
                                // atom.
                                let is_const = |a: &Option<FragAtom>| match a {
                                    Some(FragAtom::Int(_)) => true,
                                    Some(FragAtom::Bool(_)) => true,
                                    None => false,
                                };
                                let ok = if op == BinOp::Mul {
                                    is_const(&lt.atom) || is_const(&rt.atom)
                                } else {
                                    is_const(&rt.atom)
                                };
                                if !ok {
                                    return Err(FragError::new(FragErrorKind::Nonlinear, span));
                                }
                            }
                            let atom = match (&lt.atom, &rt.atom) {
                                (Some(FragAtom::Int(x)), Some(FragAtom::Int(y))) => {
                                    self.frag_eval_int_bin(op, ty, x, y, span)?
                                }
                                _ => None,
                            };
                            return Ok(FragAnalysis { ty: Ty::Int(ty), atom });
                        }
                        (Ty::Bool, Ty::Bool) if matches!(op, BinOp::Eq | BinOp::Ne) => {
                            let atom = match (&lt.atom, &rt.atom) {
                                (Some(FragAtom::Bool(a)), Some(FragAtom::Bool(b))) => {
                                    Some(FragAtom::Bool(if op == BinOp::Eq { *a == *b } else { *a != *b }))
                                }
                                _ => None,
                            };
                            return Ok(FragAnalysis { ty: Ty::Bool, atom });
                        }
                        _ => return Err(FragError::new(FragErrorKind::TypeMismatch, span)),
                    }
                }
                Err(FragError::new(FragErrorKind::NotFragment, span))
            }
            ExprKind::Field { base, name } => {
                if name.text != "len" {
                    return Err(FragError::new(FragErrorKind::NotFragment, span));
                }
                let b = self.frag_analyze_expr(module, base, None, env)?;
                let acc = b.ty.deref_for_access().strip_refined().clone();
                match acc {
                    Ty::Array { len, .. } => {
                        let atom = Some(FragAtom::Int(len));
                        Ok(FragAnalysis { ty: Ty::Int(IntTy::I64), atom })
                    }
                    Ty::ArraySeq { .. } | Ty::Slice { .. } => Ok(FragAnalysis {
                        ty: Ty::Int(IntTy::I64),
                        atom: None,
                    }),
                    _ => Err(FragError::new(FragErrorKind::NotFragment, span)),
                }
            }
            ExprKind::Call { callee, args } => {
                let callee_ast = match ast.kind(callee).clone() {
                    NodeKind::Expr(e) => e,
                    _ => return Err(FragError::new(FragErrorKind::NotFragment, span)),
                };
                let mut is_len_special = false;
                let mut callee_name = String::new();
                let mut callee_qual: Vec<Name> = Vec::new();
                if let ExprKind::Path { qual, args: type_args } = &callee_ast {
                    if !type_args.is_empty() { return Err(FragError::new(FragErrorKind::NotFragment, span)); }
                    callee_qual = qual.clone();
                    if qual.len() == 1 {
                        callee_name = qual[0].text.clone();
                        if callee_name == "len" && self.fragment_lookup_def(module, qual).is_none() {
                            is_len_special = true;
                        }
                    }
                }
                if is_len_special {
                    if args.len() != 1 {
                        return Err(FragError::new(FragErrorKind::NotFragment, span));
                    }
                    let a = self.frag_analyze_expr(module, args[0], None, env)?;
                    let acc = a.ty.deref_for_access().strip_refined().clone();
                    match acc {
                        Ty::Array { len, .. } => {
                            let atom = Some(FragAtom::Int(len.clone()));
                            return Ok(FragAnalysis { ty: Ty::Int(IntTy::I64), atom });
                        }
                        Ty::ArraySeq { .. } | Ty::Slice { .. } => {
                            return Ok(FragAnalysis { ty: Ty::Int(IntTy::I64), atom: None });
                        }
                        _ => return Err(FragError::new(FragErrorKind::NotFragment, span)),
                    }
                }
                if matches!(callee_name.as_str(), "min" | "max")
                    && callee_qual.len() == 1
                    && self.fragment_lookup_def(module, &callee_qual).is_none()
                {
                    if args.len() != 2 {
                        return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                    }
                    let a0 = self.frag_analyze_expr(module, args[0], None, env)?;
                    let hint = if a0.ty.is_int() { Some(a0.ty.clone()) } else { None };
                    let a1 = self.frag_analyze_expr(module, args[1], hint.as_ref(), env)?;
                    let ty = match (a0.ty.strip_refined(), a1.ty.strip_refined()) {
                        (Ty::Int(x), Ty::Int(y)) if x == y => *x,
                        _ => return Err(FragError::new(FragErrorKind::TypeMismatch, span)),
                    };
                    let is_max = callee_name == "max";
                    let atom = match (&a0.atom, &a1.atom) {
                        (Some(FragAtom::Int(x)), Some(FragAtom::Int(y))) => {
                            let chosen = match (x.eval(), y.eval()) {
                                (Some(xv), Some(yv)) => {
                                    let fx = FragInt::from_i128(ty, xv);
                                    let fy = FragInt::from_i128(ty, yv);
                                    let pick_x = if is_max {
                                        frag_int_gt(fx, fy)
                                    } else {
                                        frag_int_lt(fx, fy)
                                    };
                                    ConstVal::Lit(if pick_x { xv } else { yv })
                                }
                                _ => ConstVal::MinMax {
                                    is_max,
                                    ty,
                                    lhs: Box::new(x.clone()),
                                    rhs: Box::new(y.clone()),
                                },
                            };
                            Some(FragAtom::Int(chosen))
                        }
                        _ => None,
                    };
                    return Ok(FragAnalysis { ty: Ty::Int(ty), atom });
                }
                if callee_name == "old" {
                    return Err(FragError::new(FragErrorKind::NotFragment, span));
                }
                let callee_res = if let Some(res) =
                    self.module_infos[module].resolutions.get(callee.0 as usize).copied()
                {
                    match res {
                        Resolution::Def(id) => Some(id),
                        _ => None,
                    }
                } else {
                    None
                };
                let def_id = match callee_res {
                    Some(id) => id,
                    None => {
                        if callee_qual.is_empty() {
                            return Err(FragError::new(FragErrorKind::NotFragment, span));
                        }
                        self.fragment_lookup_def(module, &callee_qual)
                            .ok_or_else(|| FragError::new(FragErrorKind::UnknownName, span))?
                    }
                };
                self.ensure_def_resolved(def_id);
                let def = self.def_clone(def_id);
                let DefKind::Fn(f) = def.kind.clone() else {
                    return Err(FragError::new(FragErrorKind::NotFragment, span));
                };
                if !matches!(f.purity, Purity::Pure | Purity::Spec) || f.is_recursive {
                    return Err(FragError::new(FragErrorKind::NotFragment, span));
                }
                if !def.generics.is_empty() {
                    return Err(FragError::new(FragErrorKind::NonConstant, span));
                }
                if env.visiting.contains(&def_id) {
                    return Err(FragError::new(FragErrorKind::RecursiveCall, span));
                }
                if args.len() != f.params.len() {
                    return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                }
                let mut arg_vals = Vec::new();
                for (i, &a) in args.iter().enumerate() {
                    let p = &f.params[i];
                    let an = self.frag_analyze_expr(module, a, Some(&p.ty), env)?;
                    if p.ty.strip_refined() != an.ty.strip_refined() {
                        return Err(FragError::new(FragErrorKind::TypeMismatch, ast.span(a)));
                    }
                    arg_vals.push(an.atom);
                }
                let mut child = FragEnv {
                    module: def.module,
                    locals: HashMap::new(),
                    visiting: env.visiting.clone(),
                    depth: env.depth + 1,
                };
                child.visiting.insert(def_id);
                for (p, atom) in f.params.iter().zip(arg_vals.into_iter()) {
                    child.locals.insert(
                        p.name.clone(),
                        FragLocalVal { ty: p.ty.clone(), atom },
                    );
                }
                let body = f.body.ok_or_else(|| FragError::new(FragErrorKind::NotFragment, span))?;
                let ret = f.ret.clone();
                let out = self.frag_eval_block(def.module, body, Some(&ret), &mut child)?;
                Ok(FragAnalysis { ty: ret, atom: out.atom })
            }
            ExprKind::Builtin(Builtin::Sizeof(ty_node)) => {
                let t = self.resolve_type(module, ty_node);
                if t.is_error() || !self.ty_is_fixed(&t) {
                    return Err(FragError::new(FragErrorKind::TypeMismatch, span));
                }
                let mut seen = Vec::new();
                let size = self
                    .frag_type_size(&t, span, &mut seen)
                    .ok_or_else(|| FragError::new(FragErrorKind::TypeMismatch, span))?
                    .0;
                Ok(FragAnalysis {
                    ty: Ty::Int(IntTy::Usize),
                    atom: Some(FragAtom::Int(ConstVal::Lit(size as i128))),
                })
            }
            _ => Err(FragError::new(FragErrorKind::NotFragment, span)),
        }
    }

    fn frag_eval_block(
        &mut self,
        module: usize,
        body: NodeId,
        expected: Option<&Ty>,
        env: &mut FragEnv,
    ) -> Result<FragAnalysis, FragError> {
        let ast = self.loaded.modules[module].ast.clone();
        let blk = ast
            .block(body)
            .cloned()
            .ok_or_else(|| FragError::new(FragErrorKind::NotFragment, ast.span(body)))?;
        let last = blk.stmts.last().copied();
        for sid in blk.stmts {
            match ast.kind(sid).clone() {
                NodeKind::Stmt(StmtKind::Let { kind, pat, ty, init, span }) => {
                    if kind == BindingKind::Var {
                        return Err(FragError::new(FragErrorKind::NotFragment, span));
                    }
                    let init = init.ok_or_else(|| FragError::new(FragErrorKind::NotFragment, span))?;
                    let pat_name = match ast.kind(pat) {
                        NodeKind::Pattern(PatternKind::Path { qual, variant, sub }) if qual.len() == 1 && variant.is_none() && matches!(sub, PatternSub::None) => {
                            qual[0].text.clone()
                        }
                        NodeKind::Pattern(PatternKind::Wildcard) => "_".to_string(),
                        _ => return Err(FragError::new(FragErrorKind::NotFragment, ast.span(pat))),
                    };
                    let ann = ty.map(|t| self.resolve_type(module, t));
                    let an = self.frag_analyze_expr(module, init, ann.as_ref(), env)?;
                    let out_ty = ann.unwrap_or(an.ty);
                    if pat_name != "_" {
                        env.locals.insert(
                            pat_name,
                            FragLocalVal { ty: out_ty, atom: an.atom },
                        );
                    }
                }
                NodeKind::Stmt(StmtKind::Expr { expr, .. }) => match ast.kind(expr).clone() {
                    NodeKind::Expr(ExprKind::Return(Some(e))) if Some(sid) == last && blk.tail.is_none() => {
                        let an = self.frag_analyze_expr(module, e, expected, env)?;
                        let out_ty = expected.cloned().unwrap_or(an.ty);
                        return Ok(FragAnalysis { ty: out_ty, atom: an.atom });
                    }
                    _ => {
                        return Err(FragError::new(
                            FragErrorKind::NotFragment,
                            ast.span(sid),
                        ));
                    }
                },
                _ => return Err(FragError::new(FragErrorKind::NotFragment, ast.span(sid))),
            }
        }
        if let Some(t) = blk.tail {
            let an = self.frag_analyze_expr(module, t, expected, env)?;
            let out_ty = expected.cloned().unwrap_or(an.ty);
            return Ok(FragAnalysis { ty: out_ty, atom: an.atom });
        }
        Err(FragError::new(FragErrorKind::NotFragment, ast.span(body)))
    }

    // Include shadowing runtime bindings, but only const initializers have an
    // atom. Keep this separate from signature locals captured by refinements.
    fn enter_fragment_scope(&mut self, ctx: &FnCtx) -> HashMap<String, LocalId> {
        let scope = ctx.scopes.iter().flat_map(|s| s.iter())
            .map(|(name, &id)| (name.clone(), id)).collect();
        std::mem::replace(&mut self.fragment_locals, scope)
    }

    fn frag_env_for_type_context(&self, module: usize) -> FragEnv {
        let mut locals = HashMap::new();
        for (name, lid) in self.type_locals.iter().map(|(n, l)| (n, l)).chain(&self.fragment_locals) {
            if let Some(info) = self.locals.get(lid.0 as usize) {
                locals.insert(
                    name.clone(),
                    FragLocalVal { ty: info.ty.clone(), atom: self.local_constants.get(lid).cloned() },
                );
            }
        }
        FragEnv {
            module,
            locals,
            visiting: HashSet::new(),
            depth: 0,
        }
    }

    /// Analyze an expression in the current type-context environment without
    /// emitting diagnostics. Used for exact-width constant evaluation.
    pub(crate) fn frag_analyze_const(
        &mut self,
        module: usize,
        node: NodeId,
        expected: Option<&Ty>,
    ) -> Result<FragAnalysis, FragError> {
        let mut env = self.frag_env_for_type_context(module);
        env.module = module;
        self.frag_analyze_expr(module, node, expected, &mut env)
    }

    /// Evaluate a constant expression under a declared expected type (used for
    /// const generic arguments). Does not read or write the shared per-node
    /// cache because the result can depend on the expected width.
    pub(crate) fn eval_const_val_expected(
        &mut self,
        module: usize,
        node: NodeId,
        expected: &Ty,
    ) -> Option<(ConstVal, Ty)> {
        if self.fragment_depth > 96 {
            return None;
        }
        self.fragment_depth += 1;
        let an = self.frag_analyze_const(module, node, Some(expected));
        self.fragment_depth -= 1;
        match an {
            Ok(FragAnalysis { ty, atom: Some(FragAtom::Int(cv)) })
                if Self::frag_int_ty(&ty).is_some() =>
            {
                Some((cv, ty))
            }
            _ => None,
        }
    }

    /// Existing `eval_const_val` entry point adapted to the M12 fragment
    /// evaluator. Returns `None` for non-fragment/non-constant expressions;
    /// symbolic const-generic expressions are returned as `ConstVal` trees.
    pub(crate) fn eval_const_val_m12(&mut self, module: usize, node: NodeId) -> Option<ConstVal> {
        if let Some(v) = self.module_infos[module]
            .node_consts
            .get(node.0 as usize)
            .and_then(|x| x.clone())
        {
            return Some(v);
        }
        if self.fragment_depth > 96 {
            return None;
        }
        self.fragment_depth += 1;
        let an = self.frag_analyze_const(module, node, None);
        self.fragment_depth -= 1;
        let val = match an {
            Ok(FragAnalysis { ty, atom: Some(FragAtom::Int(cv)) }) if Self::frag_int_ty(&ty).is_some() => {
                Some(cv)
            }
            _ => None,
        };
        if let Some(v) = &val {
            if (node.0 as usize) < self.module_infos[module].node_consts.len() {
                self.module_infos[module].node_consts[node.0 as usize] = Some(v.clone());
            }
        }
        val
    }

    pub(crate) fn record_fragment_result(
        &mut self,
        module: usize,
        kind: &'static str,
        span: Span,
        value: &ConstVal,
    ) {
        let text = match value.eval() {
            Some(v) => format!("{}", v),
            None => format!("{}", value),
        };
        if !self
            .fragment_results
            .iter()
            .any(|r| r.module == module && r.kind == kind && r.span == span && r.value == text)
        {
            self.fragment_results.push(FragmentResult {
                module,
                kind,
                span,
                value: text,
            });
        }
    }
}

fn frag_int_lt(a: FragInt, b: FragInt) -> bool {
    let ty = a.ty();
    if ty.is_signed() {
        a.to_i128() < b.to_i128()
    } else {
        a.raw() < b.raw()
    }
}

fn frag_int_gt(a: FragInt, b: FragInt) -> bool {
    let ty = a.ty();
    if ty.is_signed() {
        a.to_i128() > b.to_i128()
    } else {
        a.raw() > b.raw()
    }
}
