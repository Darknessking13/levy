//! Post-typecheck semantic analyses: data-stack assignment, root sets, and
//! M8 lifetime/move diagnostics (E0101, E0104, E0107, E0503).

use levy_ast::{
    GuardKind,
    AssignOp, Ast, Block, Builtin, ExprKind, NodeId, NodeKind, PatternKind, StmtKind, UnaryOp,
};
use levy_diag::{Diagnostic, Span};
use levy_sema::types::{
    CheckedProgram, DefId, DefKind, LocalId, Resolution, SeqKindTy, Ty,
    fields_with_args, variants_with_args,
};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default)]
pub struct StackPlan {
    /// Every non-fixed local that owns backing storage gets a static stack id.
    pub local_stacks: HashMap<u32, u32>,
    /// Function stack maps use program-wide definition IDs. AST node IDs
    /// are local to a module, so using them aliases unrelated callers.
    pub fn_base: HashMap<u32, u32>,
    pub fn_count: HashMap<u32, u32>,
    pub temp_stack: HashMap<u32, u32>,
    pub n_stacks: u32,
}

impl StackPlan {
    pub fn local_stack(&self, id: LocalId) -> Option<u32> {
        self.local_stacks.get(&id.0).copied()
    }
}

pub fn type_needs_stack(checked: &CheckedProgram, ty: &Ty) -> bool {
    fn rec(checked: &CheckedProgram, ty: &Ty, seen: &mut Vec<DefId>) -> bool {
        match ty.strip_refined() {
            Ty::ArraySeq { .. } => true,
            Ty::Array { elem, .. } => rec(checked, elem, seen),
            Ty::Tuple(ts) => ts.iter().any(|t| rec(checked, t, seen)),
            Ty::Optional(inner) => rec(checked, inner, seen),
            Ty::ErrorUnion(a, b) => rec(checked, a, seen) || rec(checked, b, seen),
            Ty::Struct { def, args } => {
                if seen.contains(def) {
                    return false;
                }
                seen.push(*def);
                let r = match &checked.def(*def).kind {
                    DefKind::Struct(s) => fields_with_args(&s.fields, *def, args).iter().any(|f| rec(checked, &f.ty, seen)),
                    _ => false,
                };
                seen.pop();
                r
            }
            Ty::Enum { var_mode, .. } => *var_mode,
            Ty::Pool(_) => true,
            _ => false,
        }
    }
    rec(checked, ty, &mut Vec::new())
}

pub fn build_stack_plan(checked: &CheckedProgram) -> StackPlan {
    let mut plan = StackPlan::default();
    let mut base = 0u32;
    for (i, def) in checked.defs.iter().enumerate() {
        let DefKind::Fn(info) = &def.kind else { continue };
        if !def.generics.is_empty() {
            continue;
        }
        if info.body.is_none() {
            continue;
        }
        let function = i as u32;
        let mut ids: Vec<u32> = checked
            .locals
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                if l.module == def.module && l.fn_node == Some(def.node)
                    && !info.params.iter().any(|p| p.local.0 == i as u32)
                    && type_needs_stack(checked, &l.ty)
                {
                    Some(i as u32)
                } else {
                    None
                }
            })
            .collect();
        ids.sort_unstable();
        let fn_base = base;
        for (k, lid) in ids.iter().enumerate() {
            plan.local_stacks.insert(*lid, base + k as u32);
        }
        let temp = base + ids.len() as u32;
        plan.temp_stack.insert(function, temp);
        let count = ids.len() as u32 + 1;
        plan.fn_base.insert(function, fn_base);
        plan.fn_count.insert(function, count);
        base += count;
    }
    plan.n_stacks = base.max(1);
    plan
}

pub fn analyze_checked(checked: &CheckedProgram) -> Vec<Diagnostic> {
    let plan = build_stack_plan(checked);
    let mut diags = Vec::new();
    let mut analyzer = Analyzer { checked, _plan: &plan, diags: Vec::new() };
    for (m, module) in checked.loaded.modules.iter().enumerate() {
        let ast = &module.ast;
        for &item in &ast.items {
            match ast.kind(item) {
                NodeKind::Fn(f) => {
                    if let levy_ast::FnBody::Block(body) = &f.body {
                        let _ = f;
                        // Skip generic templates; concrete specializations are
                        // synthesized as top-level defs (not AST items).
                        if let Some(def) = checked.defs.iter().find(|d| d.module == m && d.node == item) {
                            if !def.generics.is_empty() {
                                continue;
                            }
                        }
                        analyzer.check_fn(m, item, *body);
                    }
                }
                _ => {}
            }
        }
        // Synthetic specializations (generic functions and closures) are
        // appended to checked.defs after the original source items.
        for def in checked.defs.iter().skip(checked.source_def_count) {
            if def.module != m { continue; }
            if let DefKind::Fn(info) = &def.kind {
                if let Some(body) = info.body {
                    analyzer.check_fn(def.module, def.node, body);
                }
            }
        }
    }
    diags.extend(analyzer.diags);
    diags
}

#[derive(Clone, Debug)]
struct LocalMeta {
    name: String,
    ty: Ty,
    depth: usize,
    is_param: bool,
    non_fixed: bool,
    decl_span: Span,
}

struct FnWalk<'a> {
    checked: &'a CheckedProgram,
    module: usize,
    metas: HashMap<u32, LocalMeta>,
    scopes: Vec<Vec<u32>>,
    depth: usize,
    stmt_index: usize,
    roots: HashMap<u32, HashSet<u32>>,
    last_use: HashMap<u32, usize>,
    last_use_span: HashMap<u32, Span>,
    first_use: HashMap<u32, usize>,
    shrink_events: Vec<(usize, u32, Span, String, Option<(u32, usize)>)>,
    pool_free_events: Vec<(usize, u32, Span, String)>,
    len_marks: HashMap<u32, (u32, usize)>,
    view_origin: HashMap<u32, usize>,
    view_spans: HashMap<u32, Span>,
    is_recursive_fn: bool,
    diags: Vec<Diagnostic>,
}

struct Analyzer<'a> {
    checked: &'a CheckedProgram,
    _plan: &'a StackPlan,
    diags: Vec<Diagnostic>,
}

impl<'a> Analyzer<'a> {
    fn check_fn(&mut self, module: usize, fn_node: NodeId, body: NodeId) {
        let def = self.checked.defs.iter().find(|d| d.module == module && d.node == fn_node);
        let fn_info = def.and_then(|d| match &d.kind {
            DefKind::Fn(f) => Some(f.clone()),
            _ => None,
        });
        let Some(fn_info) = fn_info else { return };
        let fn_name = fn_info.name.clone();
        let ast = &self.checked.loaded.modules[module].ast;
        let body_block = match ast.block(body) {
            Some(b) => b.clone(),
            None => return,
        };
        let mut w = FnWalk {
            checked: self.checked,
            module,
            metas: HashMap::new(),
            scopes: vec![Vec::new()],
            depth: 0,
            stmt_index: 0,
            roots: HashMap::new(),
            last_use: HashMap::new(),
            last_use_span: HashMap::new(),
            first_use: HashMap::new(),
            shrink_events: Vec::new(),
            pool_free_events: Vec::new(),
            len_marks: HashMap::new(),
            view_origin: HashMap::new(),
            view_spans: HashMap::new(),
            is_recursive_fn: fn_info.is_recursive,
            diags: Vec::new(),
        };
        // Parameters are caller-rooted (depth 0).
        for p in &fn_info.params {
            let name = self
                .checked
                .locals
                .get(p.local.0 as usize)
                .map(|l| l.name.clone())
                .unwrap_or_else(|| p.name.clone());
            let nf = type_needs_stack(self.checked, &p.ty);
            w.metas.insert(
                p.local.0,
                LocalMeta {
                    name,
                    ty: p.ty.clone(),
                    depth: 0,
                    is_param: true,
                    non_fixed: nf,
                    decl_span: p.span,
                },
            );
            if let Some(list) = w.scopes.last_mut() {
                list.push(p.local.0);
            }
            if is_ref_like(&p.ty) {
                // A parameter's own view is rooted at the caller-provided
                // placeholder (depth 0), and further views derived from it
                // remain rooted at that placeholder.
                let mut rs = HashSet::new();
                rs.insert(p.local.0);
                w.roots.insert(p.local.0, rs);
                w.view_origin.insert(p.local.0, 0);
            }
        }
        w.walk_block(&body_block, &fn_info);
        if let Some(tail) = body_block.tail {
            let ret_ty = fn_info.ret.clone();
            if is_ref_like(&ret_ty) || w.ty_contains_ref(&ret_ty) {
                if is_ref_like(&ret_ty)
                    && is_call_temp_view(ast, self.checked, module, tail)
                {
                    let d = Diagnostic::error(
                        "E0101",
                        "reference `return value` outlives its temporary root",
                        ast.span(tail),
                    )
                    .label(ast.span(tail), "view of a temporary value cannot be returned")
                    .help("bind the owning value to a local first, or return the owning value itself");
                    w.diags.push(d);
                } else {
                    w.check_outlives(
                        "return value",
                        &ret_ty,
                        0,
                        tail,
                        ast.span(tail),
                        true,
                    );
                }
            }
        }
        // E0104: shrinking `[+]T`/`[+-]T` while a view rooted at it is live.
        for (idx, arr_id, span, method, balanced) in w.shrink_events.clone() {
            let arr_meta = match w.metas.get(&arr_id) {
                Some(m) => m.clone(),
                None => continue,
            };
            let mut culprit: Option<(String, Span, Span, &'static str)> = None;
            let mut ids: Vec<u32> = w.roots.keys().copied().collect();
            ids.sort_unstable();
            for view_id in ids {
                let roots = match w.roots.get(&view_id) {
                    Some(r) => r,
                    None => continue,
                };
                if view_id == arr_id || !roots.contains(&arr_id) {
                    continue;
                }
                let view_meta = match w.metas.get(&view_id) {
                    Some(m) => m,
                    None => continue,
                };
                if !type_carries_element_view(self.checked, &view_meta.ty) {
                    continue;
                }
                let last = w.last_use.get(&view_id).copied().unwrap_or(0);
                if last > idx {
                    if let Some((mark_owner, mark_idx)) = balanced {
                        if mark_owner == arr_id {
                            let origin = w.view_origin.get(&view_id).copied().unwrap_or(0);
                            // A balanced `truncate(mark)` restores the entry
                            // length; views that predate `mark` point below it.
                            if origin < mark_idx {
                                continue;
                            }
                        }
                    }
                    let use_span = w
                        .last_use_span
                        .get(&view_id)
                        .copied()
                        .unwrap_or(view_meta.decl_span);
                    let kind = match view_meta.ty.strip_refined() {
                        Ty::Ref { .. } => "reference",
                        Ty::Slice { .. } => "slice",
                        _ => "value",
                    };
                    let origin = w.view_spans.get(&view_id).copied().unwrap_or(view_meta.decl_span);
                    culprit = Some((view_meta.name.clone(), origin, use_span, kind));
                    break;
                }
            }
            if let Some((view_name, decl_span, use_span, view_kind)) = culprit {
                let mut d = Diagnostic::error(
                    "E0104",
                    format!(
                        "cannot shrink `{}` while {} `{}` is still live",
                        arr_meta.name, view_kind, view_name
                    ),
                    span,
                )
                .label(decl_span, format!("`{}` borrows from `{}` here", view_name, arr_meta.name))
                .primary_label(
                    span,
                    format!("shrinks `{}` while `{}` is live", arr_meta.name, view_name),
                );
                if !use_span.is_dummy() {
                    d = d.label(use_span, format!("`{}` is later used here", view_name));
                }
                let shrink_desc = if method == "reassignment" {
                    format!("reassigning `{}`", arr_meta.name)
                } else {
                    format!("shrinking `{}`", arr_meta.name)
                };
                d = d.help(format!(
                    "finish using `{}` before {}, or use `copy({})` if owned bytes are needed",
                    view_name, shrink_desc, view_name
                ));
                self.diags.push(d);
            }
        }
        // M13 §5.3 R3: freeing/clearing a pool while a reference rooted at
        // it is live is a compile-time error.
        for (idx, pool_id, span, method) in w.pool_free_events.clone() {
            let pool_meta = match w.metas.get(&pool_id) {
                Some(m) => m.clone(),
                None => continue,
            };
            let mut culprit: Option<(String, Span, Span)> = None;
            let mut ids: Vec<u32> = w.roots.keys().copied().collect();
            ids.sort_unstable();
            for view_id in ids {
                let roots = match w.roots.get(&view_id) {
                    Some(r) => r,
                    None => continue,
                };
                if view_id == pool_id || !roots.contains(&pool_id) {
                    continue;
                }
                let view_meta = match w.metas.get(&view_id) {
                    Some(m) => m,
                    None => continue,
                };
                if !type_carries_element_view(self.checked, &view_meta.ty) {
                    continue;
                }
                let origin = w.view_origin.get(&view_id).copied().unwrap_or(0);
                if origin > idx {
                    continue;
                }
                let last = w.last_use.get(&view_id).copied().unwrap_or(0);
                if last > idx {
                    let use_span = w
                        .last_use_span
                        .get(&view_id)
                        .copied()
                        .unwrap_or(view_meta.decl_span);
                    culprit = Some((view_meta.name.clone(), view_meta.decl_span, use_span));
                    break;
                }
            }
            if let Some((view_name, decl_span, use_span)) = culprit {
                let mut d = Diagnostic::error(
                    "E0104",
                    format!(
                        "cannot call `{}` on pool `{}` while reference `{}` is still live",
                        method, pool_meta.name, view_name
                    ),
                    span,
                )
                .label(decl_span, format!("`{}` borrows from pool `{}` here", view_name, pool_meta.name))
                .label(
                    span,
                    format!("frees slots of `{}` while `{}` is live", pool_meta.name, view_name),
                );
                if !use_span.is_dummy() {
                    d = d.label(use_span, format!("`{}` is later used here", view_name));
                }
                d = d.help(format!(
                    "finish using `{}` before calling `pool.{}`, or keep using a `{}@` handle instead",
                    view_name,
                    method,
                    "T"
                ));
                self.diags.push(d);
            }
        }
        self.diags.extend(w.diags);
        let _ = fn_name;
    }
}

fn is_ref_like(ty: &Ty) -> bool {
    matches!(ty.strip_refined(), Ty::Ref { .. } | Ty::Slice { .. })
}

/// A reference to a grow-shrink array *handle* (`&[+-]T`), as opposed to a
/// reference/slice into its element storage. The handle remains valid across
/// shrinking; only element views are invalidated.
fn is_growshrink_handle_ty(ty: &Ty) -> bool {
    match ty.strip_refined() {
        Ty::Ref { inner, .. } => matches!(
            inner.strip_refined(),
            Ty::ArraySeq { kind: SeqKindTy::GrowShrink, .. }
        ),
        _ => false,
    }
}

/// Whether a value of `ty` can carry a reference/slice into element storage
/// (and therefore must be treated as a live view by the shrink check).
fn type_carries_element_view(checked: &CheckedProgram, ty: &Ty) -> bool {
    fn rec(checked: &CheckedProgram, ty: &Ty, seen: &mut Vec<DefId>) -> bool {
        match ty.strip_refined() {
            Ty::Slice { .. } => true,
            Ty::Ref { inner, .. } => {
                !matches!(
                    inner.strip_refined(),
                    Ty::ArraySeq { kind: SeqKindTy::Grow | SeqKindTy::GrowShrink, .. }
                        | Ty::Pool(_)
                        | Ty::Queue(_)
                ) // pointers to handles themselves are not element views
            }
            Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } => rec(checked, elem, seen),
            Ty::Tuple(ts) => ts.iter().any(|t| rec(checked, t, seen)),
            Ty::Optional(inner) => rec(checked, inner, seen),
            Ty::ErrorUnion(a, b) => rec(checked, a, seen) || rec(checked, b, seen),
            Ty::Struct { def, args } => {
                if seen.contains(def) {
                    return false;
                }
                seen.push(*def);
                let r = match &checked.def(*def).kind {
                    DefKind::Struct(s) => fields_with_args(&s.fields, *def, args).iter().any(|f| rec(checked, &f.ty, seen)),
                    _ => false,
                };
                seen.pop();
                r
            }
            Ty::Enum { def, var_mode, args } => {
                if !var_mode {
                    return false;
                }
                if seen.contains(def) {
                    return false;
                }
                seen.push(*def);
                let r = match &checked.def(*def).kind {
                    DefKind::Enum(e) => variants_with_args(&e.variants, *def, args).iter().any(|v| match &v.kind {
                        levy_sema::types::VariantKindInfo::Unit => false,
                        levy_sema::types::VariantKindInfo::Tuple(ts) => {
                            ts.iter().any(|t| rec(checked, t, seen))
                        }
                        levy_sema::types::VariantKindInfo::Struct(fs) => {
                            fs.iter().any(|f| rec(checked, &f.ty, seen))
                        }
                    }),
                    _ => false,
                };
                seen.pop();
                r
            }
            _ => false,
        }
    }
    rec(checked, ty, &mut Vec::new())
}

impl<'a> FnWalk<'a> {
    fn ast(&self) -> &Ast {
        &self.checked.loaded.modules[self.module].ast
    }

    fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
        self.depth += 1;
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
        self.depth -= 1;
    }

    fn active_nonfixed(&self) -> Option<u32> {
        for scope in self.scopes.iter().rev() {
            for id in scope.iter().rev() {
                if let Some(m) = self.metas.get(id) {
                    if m.non_fixed && !m.is_param {
                        return Some(*id);
                    }
                }
            }
        }
        None
    }

    fn note_use(&mut self, id: u32) {
        self.note_use_span(id, Span::dummy());
    }

    fn note_use_span(&mut self, id: u32, span: Span) {
        let idx = self.stmt_index;
        self.last_use.insert(id, idx);
        if !span.is_dummy() {
            self.last_use_span.insert(id, span);
        }
        self.first_use.entry(id).or_insert(idx);
    }

    fn shrink_owner(&self, lid: u32) -> u32 {
        if let Some(m) = self.metas.get(&lid) {
            if is_ref_like(&m.ty) {
                if let Some(rs) = self.roots.get(&lid) {
                    if rs.len() == 1 {
                        return *rs.iter().next().unwrap();
                    }
                }
            }
        }
        lid
    }

    /// Resolve the owning array local for an array expression or a reference
    /// to one (including through struct fields like `ctx.scratch`).
    fn receiver_owner(&mut self, base: NodeId) -> Option<u32> {
        let ast = self.ast().clone();
        let bty = self.checked.node_ty(self.module, base).clone();
        if matches!(bty.strip_refined(), Ty::Ref { .. } | Ty::Slice { .. }) {
            let roots = self.expr_roots(base);
            if roots.len() == 1 {
                return Some(*roots.iter().next().unwrap());
            }
        }
        if let ExprKind::Unary { op: UnaryOp::Deref, expr } = ast.expr(base) {
            let ity = self.checked.node_ty(self.module, *expr).clone();
            if matches!(ity.strip_refined(), Ty::Ref { .. }) {
                let roots = self.expr_roots(*expr);
                if roots.len() == 1 {
                    return Some(*roots.iter().next().unwrap());
                }
            }
        }
        if let Some(lid) = self.place_root_local(base) {
            if let Some(m) = self.metas.get(&lid) {
                if is_ref_like(&m.ty) {
                    return Some(self.shrink_owner(lid));
                }
            }
            return Some(lid);
        }
        None
    }

    fn record_len_mark(&mut self, lid: u32, init: NodeId) {
        let ast = self.ast().clone();
        if let ExprKind::Field { base, name } = ast.expr(init) {
            if name.text == "len" {
                let base = *base;
                if let Some(owner) = self.receiver_owner(base) {
                    self.len_marks.insert(lid, (owner, self.stmt_index));
                }
            }
        }
    }

    fn balanced_truncate_mark(&mut self, owner: u32, args: &[NodeId]) -> Option<(u32, usize)> {
        let ast = self.ast().clone();
        let arg = *args.first()?;
        let ExprKind::Path { .. } = ast.expr(arg) else { return None };
        let Resolution::Local(mark) = self.checked.resolution(self.module, arg) else { return None };
        let info = *self.len_marks.get(&mark.0)?;
        if info.0 == owner {
            Some((info.0, info.1))
        } else {
            None
        }
    }

    fn roots_contain_growshrink(&self, roots: &HashSet<u32>) -> Option<LocalMeta> {
        let mut ids: Vec<u32> = roots.iter().copied().collect();
        ids.sort_unstable();
        for r in ids {
            let Some(meta) = self.meta_for_local(r) else { continue };
            let growshrink = match meta.ty.strip_refined() {
                Ty::ArraySeq { kind: SeqKindTy::GrowShrink, .. } => true,
                Ty::Ref { inner, .. } => matches!(
                    inner.strip_refined(),
                    Ty::ArraySeq { kind: SeqKindTy::GrowShrink, .. }
                ),
                _ => false,
            };
            if growshrink {
                return Some(meta);
            }
        }
        None
    }

    /// Infer roots of every reference/slice value contained in an expression.
    fn stored_roots(&mut self, node: NodeId) -> HashSet<u32> {
        let ty = self.checked.node_ty(self.module, node).clone();
        if is_ref_like(&ty) {
            let mut out = self.expr_roots(node);
            // A composite value containing refs may carry roots recorded on
            // the local itself rather than on the path expression.
            if out.is_empty() {
                if let ExprKind::Path { .. } = self.ast().expr(node) {
                    if let Resolution::Local(l) = self.checked.resolution(self.module, node) {
                        if let Some(rs) = self.roots.get(&l.0) {
                            out.extend(rs.iter().copied());
                        }
                    }
                }
            }
            return out;
        }
        let ast = self.ast().clone();
        let mut out = HashSet::new();
        match ast.expr(node) {
            ExprKind::Path { .. } => {
                if let Resolution::Local(l) = self.checked.resolution(self.module, node) {
                    self.note_use_span(l.0, ast.span(node));
                    if let Some(rs) = self.roots.get(&l.0) {
                        out.extend(rs.iter().copied());
                    }
                }
            }
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
                let bty = self.checked.node_ty(self.module, *base).clone();
                if is_ref_like(&bty) {
                    out.extend(self.expr_roots(node));
                } else {
                    out.extend(self.stored_roots(*base));
                }
            }
            ExprKind::Index { base, .. } => {
                out.extend(self.stored_roots(*base));
            }
            ExprKind::StructLit { fields, .. } => {
                for f in fields {
                    if let NodeKind::FieldInit(fi) = ast.kind(*f) {
                        out.extend(self.stored_roots(fi.value));
                    }
                }
            }
            ExprKind::Tuple(es) => {
                for e in es {
                    out.extend(self.stored_roots(*e));
                }
            }
            ExprKind::ArrayLit(levy_ast::ArrayElems::List(es)) => {
                for e in es {
                    out.extend(self.stored_roots(*e));
                }
            }
            ExprKind::ArrayLit(levy_ast::ArrayElems::Repeat(v, _)) => {
                out.extend(self.stored_roots(*v));
            }
            ExprKind::If { then_block, else_branch, .. } => {
                if let Some(b) = ast.block(*then_block) {
                    if let Some(t) = b.tail {
                        out.extend(self.stored_roots(t));
                    }
                }
                if let Some(e) = else_branch {
                    if let Some(b) = ast.block(*e) {
                        if let Some(t) = b.tail {
                            out.extend(self.stored_roots(t));
                        }
                    } else {
                        out.extend(self.stored_roots(*e));
                    }
                }
            }
            ExprKind::Block(b) => {
                if let Some(bl) = ast.block(*b) {
                    if let Some(t) = bl.tail {
                        out.extend(self.stored_roots(t));
                    }
                }
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    if let Some(m) = ast.kind(*arm).kind_match_arm() {
                        out.extend(self.stored_roots(m.body));
                    }
                }
            }
            ExprKind::Cast { expr, .. } => out.extend(self.stored_roots(*expr)),
            ExprKind::Builtin(Builtin::Copy(e)) => out.extend(self.stored_roots(*e)),
            ExprKind::Call { callee, args } => {
                for a in args {
                    out.extend(self.stored_roots(*a));
                }
                if let ExprKind::Field { base, name } = ast.expr(*callee) {
                    let bty = self.checked.node_ty(self.module, *base).clone();
                    if matches!(bty.deref_for_access().strip_refined(), Ty::Pool(_))
                        && matches!(name.text.as_str(), "get" | "get_const")
                    {
                        out.extend(self.expr_roots(*base));
                    }
                }
            }
            ExprKind::Unary { op: UnaryOp::Addr | UnaryOp::AddrConst | UnaryOp::Deref, expr } => {
                out.extend(self.stored_roots(*expr));
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                out.extend(self.stored_roots(*lhs));
                out.extend(self.stored_roots(*rhs));
            }
            ExprKind::Try(e) | ExprKind::Bang(e) | ExprKind::Bail { expr: e, .. } => {
                out.extend(self.stored_roots(*e));
            }
            _ => {}
        }
        out
    }

    fn collect_pat_locals(&self, pat: NodeId, out: &mut Vec<u32>) {
        match self.checked.resolution(self.module, pat) {
            Resolution::Local(l) => out.push(l.0),
            _ => {}
        }
        if let Some(p) = self.ast().pattern(pat) {
            match p {
                PatternKind::Path { sub, .. } => match sub {
                    levy_ast::PatternSub::Tuple(ps) => {
                        for p in ps {
                            self.collect_pat_locals(*p, out);
                        }
                    }
                    levy_ast::PatternSub::Struct { fields, .. } => {
                        for fp in fields {
                            if let Some(fpv) = self.ast().kind(*fp).kind_field_pat() {
                                if let Some(inner) = fpv.pat {
                                    self.collect_pat_locals(inner, out);
                                } else if let Resolution::Local(l) = self.checked.resolution(self.module, *fp) {
                                    out.push(l.0);
                                }
                            }
                        }
                    }
                    _ => {}
                },
                PatternKind::Tuple(ps) => {
                    for p in ps {
                        self.collect_pat_locals(*p, out);
                    }
                }
                _ => {}
            }
        }
    }

    fn register_pat_roots(&mut self, pat: NodeId, roots: HashSet<u32>) {
        let mut ids = Vec::new();
        self.collect_pat_locals(pat, &mut ids);
        for id in ids {
            if let Some(meta) = self.meta_for_local(id) {
                if is_ref_like(&meta.ty) || self.ty_contains_ref(&meta.ty) {
                    self.roots.insert(id, roots.clone());
                    self.view_origin.insert(id, self.stmt_index);
                }
            }
        }
    }

    fn meta_for_local(&self, id: u32) -> Option<LocalMeta> {
        if let Some(m) = self.metas.get(&id) {
            return Some(m.clone());
        }
        let l = self.checked.locals.get(id as usize)?;
        Some(LocalMeta {
            name: l.name.clone(),
            ty: l.ty.clone(),
            depth: self.depth,
            is_param: false,
            non_fixed: type_needs_stack(self.checked, &l.ty),
            decl_span: l.decl_span,
        })
    }

    /// Infer root locals referenced by a ref/slice-valued expression.
    fn expr_roots(&mut self, node: NodeId) -> HashSet<u32> {
        let mut out = HashSet::new();
        let ast = self.ast().clone();
        match ast.expr(node) {
            ExprKind::Path { .. } => {
                if let Resolution::Local(l) = self.checked.resolution(self.module, node) {
                    self.note_use_span(l.0, ast.span(node));
                    if let Some(rs) = self.roots.get(&l.0) {
                        out.extend(rs.iter().copied());
                    } else {
                        out.insert(l.0);
                    }
                }
            }
            ExprKind::Unary { op: UnaryOp::Addr | UnaryOp::AddrConst, expr } => {
                // Root of a borrowed place. Accessing elements/fields through a
                // reference resolves to the reference's own roots rather than
                // the local slot holding the reference.
                out.extend(self.borrow_roots(*expr));
            }
            ExprKind::Unary { op: UnaryOp::Deref, expr } => {
                out.extend(self.expr_roots(*expr));
            }
            ExprKind::Builtin(Builtin::Copy(e)) => {
                out.extend(self.expr_roots(*e));
            }
            ExprKind::Index { base, index } => {
                out.extend(self.expr_roots(*base));
                let _ = self.expr_roots(*index);
            }
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
                out.extend(self.expr_roots(*base));
            }
            ExprKind::Slice { base, lo, hi, .. } => {
                out.extend(self.expr_roots(*base));
                if let Some(l) = lo {
                    let _ = self.expr_roots(*l);
                }
                if let Some(h) = hi {
                    let _ = self.expr_roots(*h);
                }
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                out.extend(self.expr_roots(*lhs));
                out.extend(self.expr_roots(*rhs));
            }
            ExprKind::Call { callee, args } => {
                // A call returning a view inherits roots from reference args.
                for a in args {
                    out.extend(self.expr_roots(*a));
                }
                if let ExprKind::Field { base, name } = ast.expr(*callee) {
                    let bty = self.checked.node_ty(self.module, *base).clone();
                    if matches!(bty.deref_for_access().strip_refined(), Ty::Pool(_))
                        && matches!(name.text.as_str(), "get" | "get_const")
                    {
                        out.extend(self.expr_roots(*base));
                    }
                }
            }
            ExprKind::If { cond, then_block, else_branch, .. } => {
                let _ = self.expr_roots(*cond);
                if let Some(b) = ast.block(*then_block) {
                    if let Some(t) = b.tail {
                        out.extend(self.expr_roots(t));
                    }
                }
                if let Some(e) = else_branch {
                    out.extend(self.expr_roots(*e));
                }
            }
            ExprKind::Block(b) => {
                if let Some(bl) = ast.block(*b) {
                    for s in &bl.stmts {
                        if let NodeKind::Stmt(StmtKind::Let { init, .. }) = ast.kind(*s) {
                            if let Some(i) = init {
                                let _ = self.expr_roots(*i);
                            }
                        }
                    }
                    if let Some(t) = bl.tail {
                        out.extend(self.expr_roots(t));
                    }
                }
            }
            ExprKind::ArrayLit(elems) => match elems {
                levy_ast::ArrayElems::List(items) => {
                    for i in items {
                        out.extend(self.expr_roots(*i));
                    }
                }
                levy_ast::ArrayElems::Repeat(v, c) => {
                    out.extend(self.expr_roots(*v));
                    let _ = self.expr_roots(*c);
                }
            },
            ExprKind::Tuple(es) => {
                for e in es {
                    out.extend(self.expr_roots(*e));
                }
            }
            ExprKind::Try(e) | ExprKind::Bang(e) | ExprKind::Bail { expr: e, .. } => {
                out.extend(self.expr_roots(*e));
            }
            _ => {}
        }
        out
    }

    fn borrow_roots(&mut self, node: NodeId) -> HashSet<u32> {
        let ast = self.ast().clone();
        let mut out = HashSet::new();
        match ast.expr(node) {
            ExprKind::Path { .. } => {
                if let Some(lid) = self.place_root_local(node) {
                    self.note_use_span(lid, ast.span(node));
                    out.insert(lid);
                }
            }
            ExprKind::Unary { op: UnaryOp::Deref, expr } => {
                out.extend(self.expr_roots(*expr));
            }
            ExprKind::Field { base, .. }
            | ExprKind::TupleIndex { base, .. }
            | ExprKind::Index { base, .. } => {
                let bty = self.checked.node_ty(self.module, *base).clone();
                if matches!(bty.strip_refined(), Ty::Ref { .. } | Ty::Slice { .. }) {
                    out.extend(self.expr_roots(*base));
                } else {
                    out.extend(self.borrow_roots(*base));
                }
            }
            _ => {
                if let Some(lid) = self.place_root_local(node) {
                    self.note_use_span(lid, ast.span(node));
                    out.insert(lid);
                } else {
                    out.extend(self.expr_roots(node));
                }
            }
        }
        out
    }

    fn place_root_local(&self, node: NodeId) -> Option<u32> {
        let ast = self.ast();
        match ast.expr(node) {
            ExprKind::Path { .. } => match self.checked.resolution(self.module, node) {
                Resolution::Local(l) => Some(l.0),
                _ => None,
            },
            ExprKind::Unary { op: UnaryOp::Deref | UnaryOp::Addr | UnaryOp::AddrConst, expr } => {
                self.place_root_local(*expr)
            },
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } | ExprKind::Index { base, .. } => {
                self.place_root_local(*base)
            }
            _ => None,
        }
    }

    fn check_outlives(&mut self, dst_name: &str, dst_ty: &Ty, dst_depth: usize, rhs: NodeId, span: Span, is_return: bool) {
        if !is_ref_like(dst_ty) && !self.ty_contains_ref(dst_ty) {
            return;
        }
        let roots = self.stored_roots(rhs);
        self.check_outlives_roots(dst_name, dst_depth, roots, span, is_return, None);
    }

    fn check_outlives_roots(
        &mut self,
        dst_name: &str,
        dst_depth: usize,
        roots: HashSet<u32>,
        span: Span,
        is_return: bool,
        destination: Option<&LocalMeta>,
    ) {
        let mut sorted: Vec<u32> = roots.into_iter().collect();
        sorted.sort_unstable();
        for r in sorted {
            let meta = match self.meta_for_local(r) {
                Some(m) => m,
                None => continue,
            };
            if is_return {
                if meta.is_param {
                    continue; // caller-provided root
                }
            }
            if is_return || meta.depth > dst_depth {
                let mut d = Diagnostic::error(
                    "E0101",
                    format!("reference `{}` outlives its root `{}`", dst_name, meta.name),
                    span,
                )
                .label(
                    meta.decl_span,
                    format!("`{}` is owned here (depth {}) and freed at `}}`", meta.name, meta.depth),
                );
                if let Some(dst) = destination {
                    let kind = if matches!(dst.ty.strip_refined(), Ty::Slice { .. }) { "slice" } else { "reference" };
                    let owner = self.checked.ty_string(meta.ty.deref_for_access());
                    let copy = if owner == "[+]u8" { "copy the bytes into `[+]u8`" } else { "copy the data into owned storage" };
                    d = d.label(dst.decl_span, format!("`{dst_name}` lives in outer scope (depth {dst_depth})"))
                        .primary_label(span, format!("{kind} rooted at `{}` cannot be stored into `{dst_name}`", meta.name))
                        .help(format!("declare `{}` in the same or outer scope as `{dst_name}`, or {copy}", meta.name));
                } else {
                    d = d.primary_label(span, format!("`{dst_name}` cannot outlive `{}`", meta.name))
                        .help("return an owning value or a view rooted in a parameter");
                }
                self.diags.push(d);
            }
        }
    }

    fn ty_contains_ref(&self, ty: &Ty) -> bool {
        fn rec(checked: &CheckedProgram, ty: &Ty, seen: &mut Vec<DefId>) -> bool {
            match ty.strip_refined() {
                Ty::Ref { .. } | Ty::Slice { .. } => true,
                Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } => rec(checked, elem, seen),
                Ty::Tuple(ts) => ts.iter().any(|t| rec(checked, t, seen)),
                Ty::Optional(inner) => rec(checked, inner, seen),
                Ty::ErrorUnion(a, b) => rec(checked, a, seen) || rec(checked, b, seen),
                Ty::Struct { def, args } => {
                    if seen.contains(def) {
                        return false;
                    }
                    seen.push(*def);
                    let r = match &checked.def(*def).kind {
                        DefKind::Struct(s) => fields_with_args(&s.fields, *def, args).iter().any(|f| rec(checked, &f.ty, seen)),
                        _ => false,
                    };
                    seen.pop();
                    r
                }
                Ty::Enum { def, args, .. } => {
                    if seen.contains(def) {
                        return false;
                    }
                    seen.push(*def);
                    let r = match &checked.def(*def).kind {
                        DefKind::Enum(e) => variants_with_args(&e.variants, *def, args).iter().any(|v| match &v.kind {
                            levy_sema::types::VariantKindInfo::Unit => false,
                            levy_sema::types::VariantKindInfo::Tuple(ts) => {
                                ts.iter().any(|t| rec(checked, t, seen))
                            }
                            levy_sema::types::VariantKindInfo::Struct(fs) => {
                                fs.iter().any(|f| rec(checked, &f.ty, seen))
                            }
                        }),
                        _ => false,
                    };
                    seen.pop();
                    r
                }
                _ => false,
            }
        }
        rec(self.checked, ty, &mut Vec::new())
    }

    fn check_growshrink_store(&mut self, dst_ty: &Ty, init: NodeId, span: Span) {
        // R4: references/slices into a [+-]T may not be stored into
        // structs/tuples/enums/arrays/globals.
        let container = match dst_ty.strip_refined() {
            Ty::Struct { def, .. } => match &self.checked.def(*def).kind {
                DefKind::Struct(s) => Some(s.name.clone()),
                _ => None,
            },
            Ty::Tuple(_) => Some("tuple".to_string()),
            Ty::Enum { def, .. } => match &self.checked.def(*def).kind {
                DefKind::Enum(e) => Some(e.name.clone()),
                _ => None,
            },
            Ty::Array { .. } => Some("array".to_string()),
            Ty::ArraySeq { .. } => Some("array".to_string()),
            Ty::Pool(_) => Some("pool".to_string()),
            _ => None,
        };
        let Some(container_name) = container else { return };
        let exprs = self.collect_store_source_exprs(init);
        for e in exprs {
            let ety = self.checked.node_ty(self.module, e).clone();
            if is_growshrink_handle_ty(&ety) {
                // Storing `&[+-]T` itself (e.g. a `WalkCtx { scratch: &scratch }`
                // handle used to push/truncate) is permitted; only views into
                // element storage are forbidden by R4.
                continue;
            }
            let roots = self.stored_roots(e);
            if let Some(root) = self.roots_contain_growshrink(&roots) {
                let root_name = root.name;
                let root_ty = self.checked.ty_string(root.ty.deref_for_access());
                let grow_ty = root_ty.replacen("[+-]", "[+]", 1);
                let field = match self.ast().expr(init) {
                    ExprKind::StructLit { fields, .. } => fields.iter().find_map(|id| {
                        match self.ast().kind(*id) {
                            NodeKind::FieldInit(fi) if fi.value == e => fi.name.as_ref(),
                            _ => None,
                        }
                    }),
                    _ => None,
                };
                let stored = match field {
                    Some(f) => format!("stored into struct field `{container_name}.{}`", f.text),
                    None => format!("stored into `{container_name}`"),
                };
                let view_name = match self.ast().expr(e) {
                    ExprKind::Path { qual, .. } if !qual.is_empty() => qual[0].text.clone(),
                    _ => "reference".to_string(),
                };
                let mut d = Diagnostic::error(
                    "E0107",
                    format!(
                        "cannot store reference into grow-shrink array `{}` inside `{}`",
                        root_name, container_name
                    ),
                    self.ast().span(e),
                )
                .label(root.decl_span, format!("`{root_name}` is a grow-shrink `{root_ty}`"))
                .primary_label(self.ast().span(e), stored)
                .note("views into `[+-]T` may only live in local variables/parameters because pops retype stack memory")
                .help(if view_name == "reference" {
                    format!(
                        "change `{}` to grow-only `{grow_ty}`, or copy the scalar value out of the reference",
                        root_name
                    )
                } else {
                    format!(
                        "change `{}` to grow-only `{grow_ty}`, or copy the scalar value `*{}`",
                        root_name, view_name
                    )
                });
                if let Resolution::Local(l) = self.checked.resolution(self.module, e) {
                    if let Some(&origin) = self.view_spans.get(&l.0) {
                        d = d.label(origin, format!("reference rooted at grow-shrink `{root_name}`"));
                    }
                }
                let _ = span;
                self.diags.push(d);
            }
        }
    }

    fn check_recursive_ref_container(&mut self, container: &str, nodes: &[NodeId], span: Span) {
        if !self.is_recursive_fn {
            return;
        }
        for &n in nodes {
            let roots = self.stored_roots(n);
            let mut ids: Vec<u32> = roots.into_iter().collect();
            ids.sort_unstable();
            for r in ids {
                let Some(meta) = self.meta_for_local(r) else { continue };
                if meta.is_param {
                    continue;
                }
                let dg = Diagnostic::error(
                    "E0503",
                    format!(
                        "reference rooted at local `{}` cannot be stored in {} inside recursive function",
                        meta.name, container
                    ),
                    span,
                )
                .label(meta.decl_span, format!("`{}` is local to this recursive activation", meta.name))
                .note("references to a recursive function's own locals cannot be stored in containers or returned (R6)")
                .help("pass the reference down as a call argument instead, or root it in a caller-provided parameter");
                self.diags.push(dg);
            }
        }
    }

    fn collect_store_source_exprs(&self, node: NodeId) -> Vec<NodeId> {
        let ast = self.ast();
        let mut out = Vec::new();
        match ast.expr(node) {
            ExprKind::StructLit { fields, .. } => {
                for &f in fields {
                    if let NodeKind::FieldInit(fi) = ast.kind(f) {
                        out.extend(self.collect_store_source_exprs(fi.value));
                    }
                }
            }
            ExprKind::Tuple(es) => {
                for &e in es {
                    out.extend(self.collect_store_source_exprs(e));
                }
            }
            ExprKind::ArrayLit(levy_ast::ArrayElems::List(es)) => {
                for &e in es {
                    out.extend(self.collect_store_source_exprs(e));
                }
            }
            ExprKind::ArrayLit(levy_ast::ArrayElems::Repeat(v, _)) => {
                out.extend(self.collect_store_source_exprs(*v));
            }
            _ => out.push(node),
        }
        out
    }

    fn walk_block(&mut self, block: &Block, fn_info: &levy_sema::types::FnInfo) {
        let ast = self.ast().clone();
        self.push_scope();
        for &sid in &block.stmts {
            self.stmt_index += 1;
            self.walk_stmt(sid, fn_info);
        }
        if let Some(t) = block.tail {
            self.stmt_index += 1;
            self.walk_expr(t, fn_info, None);
        }
        self.pop_scope();
        let _ = ast;
    }

    fn walk_stmt(&mut self, stmt: NodeId, fn_info: &levy_sema::types::FnInfo) {
        let ast = self.ast().clone();
        let NodeKind::Stmt(sk) = ast.kind(stmt).clone() else { return };
        match sk {
            StmtKind::Let { kind, pat, init, .. } => {
                let mut local_ids = Vec::new();
                self.collect_pat_locals(pat, &mut local_ids);
                let mut declared: Vec<(u32, LocalMeta)> = Vec::new();
                let mut len_mark_candidates: Vec<u32> = Vec::new();
                for lid in local_ids {
                    let (name, ty, decl_span) = if let Some(l) = self.checked.locals.get(lid as usize) {
                        (l.name.clone(), l.ty.clone(), l.decl_span)
                    } else {
                        continue;
                    };
                    let meta = LocalMeta {
                        name,
                        ty: ty.clone(),
                        depth: self.depth,
                        is_param: false,
                        non_fixed: type_needs_stack(self.checked, &ty),
                        decl_span,
                    };
                    declared.push((lid, meta.clone()));
                    self.metas.insert(lid, meta);
                    len_mark_candidates.push(lid);
                }
                // Check initializer before making new bindings visible.
                if let Some(init_node) = init {
                    let mut roots_expr = init_node;
                    // For struct destructuring, roots come from whole initializer.
                    let _ = &mut roots_expr;
                    self.walk_expr(init_node, fn_info, None);
                    let stored = self.stored_roots(init_node);
                    for (lid, meta) in &declared {
                        if kind == levy_ast::BindingKind::Var && meta.non_fixed {
                            // active nonfixed recorded in scope below
                        }
                        if is_ref_like(&meta.ty) || self.ty_contains_ref(&meta.ty) {
                            self.roots.insert(*lid, stored.clone());
                            self.view_origin.insert(*lid, self.stmt_index);
                            self.view_spans.insert(*lid, ast.span(init_node));
                            self.check_outlives_roots(&meta.name, meta.depth, stored.clone(), ast.span(init_node), false, Some(meta));
                            // R2: a view into a call rvalue cannot be stored.
                            if is_ref_like(&meta.ty) && is_call_temp_view(&ast, self.checked, self.module, init_node) {
                                let d = Diagnostic::error(
                                    "E0101",
                                    format!("reference `{}` outlives its temporary root", meta.name),
                                    meta.decl_span,
                                )
                                .label(meta.decl_span, "view of a temporary value escapes its statement")
                                .help("bind the owning value to a local first, or pass the view directly to a call");
                                self.diags.push(d);
                            }
                        }
                        if matches!(
                            meta.ty.strip_refined(),
                            Ty::Struct { .. } | Ty::Tuple(_) | Ty::Enum { .. }
                                | Ty::Array { .. } | Ty::ArraySeq { .. } | Ty::Pool(_)
                        ) {
                            self.check_growshrink_store(&meta.ty, init_node, meta.decl_span);
                        }
                    }
                }
                if let Some(init_node) = init {
                    if len_mark_candidates.len() == 1 {
                        self.record_len_mark(len_mark_candidates[0], init_node);
                    }
                }
                for (lid, _) in declared {
                    if let Some(scope) = self.scopes.last_mut() {
                        scope.push(lid);
                    }
                }
            }
            StmtKind::Assign { lhs, op, rhs, .. } => {
                self.walk_expr(rhs, fn_info, None);
                self.walk_expr(lhs, fn_info, None);
                if op == AssignOp::Eq {
                    if self.is_recursive_fn && matches!(
                        ast.expr(lhs),
                        ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::TupleIndex { .. }
                    ) {
                        let sp = ast.span(rhs);
                        self.check_recursive_ref_container("container field/element", &[rhs], sp);
                    }
                    let lhs_ty = self.checked.node_ty(self.module, lhs).clone();
                    // Only a direct reference/aggregate rebinding changes a
                    // local's roots; assigning through `r.field` or `r[i]`
                    // mutates the pointee and leaves the reference's root set
                    // intact.
                    let rebinds_roots = is_ref_like(&lhs_ty)
                        || matches!(ast.expr(lhs), ExprKind::Path { .. });
                    if rebinds_roots {
                        if let Some(lid) = self.place_root_local(lhs) {
                            let meta = self.meta_for_local(lid);
                            if let Some(meta) = meta {
                                if is_ref_like(&meta.ty) || self.ty_contains_ref(&meta.ty) {
                                    let roots = self.stored_roots(rhs);
                                    self.roots.insert(lid, roots.clone());
                                    self.view_origin.insert(lid, self.stmt_index);
                                    self.view_spans.insert(lid, ast.span(rhs));
                                    self.check_outlives_roots(&meta.name, meta.depth, roots, ast.span(rhs), false, Some(&meta));
                                }
                            }
                        }
                    }
                    let lhs_is_shrinkable = matches!(
                        lhs_ty.strip_refined(),
                        Ty::ArraySeq { kind: SeqKindTy::Grow | SeqKindTy::GrowShrink, .. }
                    ) && !matches!(ast.expr(lhs), ExprKind::Index { .. });
                    if lhs_is_shrinkable {
                        if let Some(owner) = self.receiver_owner(lhs) {
                            self.shrink_events.push((
                                self.stmt_index,
                                owner,
                                self.ast().span(lhs),
                                "reassignment".to_string(),
                                None,
                            ));
                        }
                    }
                    if let Some(lid) = self.place_root_local(lhs) {
                        if let Some(meta) = self.meta_for_local(lid) {
                            if matches!(meta.ty.strip_refined(), Ty::Struct { .. } | Ty::Tuple(_) | Ty::Enum { .. } | Ty::Array { .. } | Ty::ArraySeq { .. }) {
                                self.check_growshrink_store(&meta.ty, rhs, self.ast().span(rhs));
                            }
                        }
                    }
                }
            }
            StmtKind::Expr { expr, .. } => {
                self.walk_expr(expr, fn_info, None);
            }
            StmtKind::Defer { body, .. } => {
                match ast.kind(body).clone() {
                    NodeKind::Block(_) => {
                        if let Some(b) = ast.block(body).cloned() {
                            self.walk_block(&b, fn_info);
                        }
                    }
                    NodeKind::Stmt(_) => {
                        self.push_scope();
                        self.stmt_index += 1;
                        self.walk_stmt(body, fn_info);
                        self.pop_scope();
                    }
                    _ => self.walk_expr(body, fn_info, None),
                }
            }
            StmtKind::Guard { kind, .. } => match kind {
                GuardKind::Let { pat, expr, else_block } => {
                    self.walk_expr(expr, fn_info, None);
                    let roots = self.stored_roots(expr);
                    if let Some(b) = ast.block(else_block).cloned() {
                        self.walk_block(&b, fn_info);
                    }
                    let mut ids = Vec::new();
                    self.collect_pat_locals(pat, &mut ids);
                    self.register_pat_roots(pat, roots);
                    for id in ids {
                        let meta = self.meta_for_local(id);
                        if let Some(meta) = meta {
                            self.metas.insert(id, meta);
                            if let Some(scope) = self.scopes.last_mut() {
                                scope.push(id);
                            }
                        }
                    }
                }
                GuardKind::Expr { cond, else_block, .. } => {
                    self.walk_expr(cond, fn_info, None);
                    if let Some(eb) = else_block {
                        if let Some(b) = ast.block(eb).cloned() {
                            self.walk_block(&b, fn_info);
                        } else {
                            self.walk_expr(eb, fn_info, None);
                        }
                    }
                }
            },
            StmtKind::Assert { cond, .. } => {
                self.walk_expr(cond, fn_info, None);
            }
        }
    }

    fn walk_expr(&mut self, node: NodeId, fn_info: &levy_sema::types::FnInfo, _parent: Option<NodeId>) {
        let ast = self.ast().clone();
        let expr = ast.expr(node).clone();
        match expr {
            ExprKind::Path { .. } => {
                if let Resolution::Local(l) = self.checked.resolution(self.module, node) {
                    self.note_use_span(l.0, ast.span(node));
                }
            }
            ExprKind::Unary { op, expr: inner } => {
                if op == UnaryOp::Deref {
                    self.walk_expr(inner, fn_info, None);
                } else if matches!(op, UnaryOp::Addr | UnaryOp::AddrConst) {
                    if let Some(l) = self.place_root_local(inner) {
                        self.note_use(l);
                    }
                    self.walk_expr(inner, fn_info, None);
                } else {
                    self.walk_expr(inner, fn_info, None);
                }
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.walk_expr(lhs, fn_info, None);
                self.walk_expr(rhs, fn_info, None);
            }
            ExprKind::Cast { expr, .. } => self.walk_expr(expr, fn_info, None),
            ExprKind::Call { callee, args } => {
                // R3: shrinking methods on grow-only arrays with live views.
                if let ExprKind::Field { base, name } = ast.expr(callee).clone() {
                    if matches!(name.text.as_str(), "clear" | "truncate" | "pop" | "pop_n") {
                        let recv_ty = self.checked.node_ty(self.module, base).clone();
                        let shrinkable = |t: &Ty| matches!(
                            t.strip_refined(),
                            Ty::ArraySeq { kind: SeqKindTy::Grow | SeqKindTy::GrowShrink, .. }
                        );
                        let is_shrinkable = shrinkable(&recv_ty)
                            || match recv_ty.strip_refined() {
                                Ty::Ref { inner, .. } | Ty::Slice { inner, .. } => shrinkable(inner),
                                _ => false,
                            };
                        if is_shrinkable {
                            if let Some(owner) = self.receiver_owner(base) {
                                let balanced = if name.text == "truncate" {
                                    self.balanced_truncate_mark(owner, &args)
                                } else {
                                    None
                                };
                                self.shrink_events.push((
                                    self.stmt_index,
                                    owner,
                                    ast.span(node),
                                    name.text.clone(),
                                    balanced,
                                ));
                            }
                        }
                    }
                    if matches!(name.text.as_str(), "free" | "try_free" | "clear") {
                        let recv_ty = self.checked.node_ty(self.module, base).clone();
                        if matches!(recv_ty.deref_for_access().strip_refined(), Ty::Pool(_)) {
                            if let Some(owner) = self.receiver_owner(base) {
                                self.pool_free_events.push((
                                    self.stmt_index,
                                    owner,
                                    ast.span(node),
                                    name.text.clone(),
                                ));
                            }
                        }
                    }
                }
                // E0503 recursive call with live non-fixed local.
                if let Resolution::Def(def) = self.checked.resolution(self.module, callee) {
                    let d = self.checked.def(def);
                    let is_rec = match &d.kind {
                        DefKind::Fn(fi) => fi.is_recursive,
                        _ => false,
                    };
                    if is_rec && fn_info.is_recursive {
                        if let Some(lid) = self.active_nonfixed() {
                            if let Some(meta) = self.meta_for_local(lid) {
                                let ty = self.checked.ty_string(&meta.ty);
                                let name = &meta.name;
                                let init = if matches!(meta.ty.strip_refined(), Ty::ArraySeq { .. }) { " = []" } else { "" };
                                let dg = Diagnostic::error(
                                    "E0503",
                                    format!(
                                        "non-fixed local `{}` cannot remain live across recursive call to `{}`",
                                        meta.name, d.name
                                    ),
                                    ast.span(node),
                                )
                                .context(fn_info.signature_span)
                                .label(
                                    meta.decl_span,
                                    format!("`{}` occupies a data stack until `}}` of `{}`", meta.name, fn_info.name),
                                )
                                .primary_label(
                                    ast.span(node),
                                    format!("recursive call back into `{}` while `{}` is still in scope", d.name, meta.name),
                                )
                                .note(format!("keeping `{name}` alive across recursion would require unbounded data stacks"))
                                .help(format!("scope `{name}` inside `{{ var {name}: {ty}{init}; ... }}` before recursing, or pass `&{ty}` in from a non-recursive caller"));
                                self.diags.push(dg);
                            }
                        }
                    }
                }
                self.walk_expr(callee, fn_info, None);
                for a in args {
                    self.walk_expr(a, fn_info, None);
                }
            }
            ExprKind::Field { base, name } => {
                self.walk_expr(base, fn_info, None);
                if matches!(name.text.as_str(), "clear") {
                    // fallthrough: method handlers below see Call
                }
            }
            ExprKind::TupleIndex { base, .. } => self.walk_expr(base, fn_info, None),
            ExprKind::Index { base, index } => {
                self.walk_expr(base, fn_info, None);
                self.walk_expr(index, fn_info, None);
            }
            ExprKind::Slice { base, lo, hi, .. } => {
                self.walk_expr(base, fn_info, None);
                if let Some(l) = lo {
                    self.walk_expr(l, fn_info, None);
                }
                if let Some(h) = hi {
                    self.walk_expr(h, fn_info, None);
                }
            }
            ExprKind::Try(inner) | ExprKind::Bang(inner) => {
                self.walk_expr(inner, fn_info, None);
            }
            ExprKind::Bail { expr, .. } => {
                self.walk_expr(expr, fn_info, None);
            }
            ExprKind::Return(inner) => {
                if let Some(e) = inner {
                    if is_ref_like(&fn_info.ret)
                        && is_call_temp_view(&ast, self.checked, self.module, e)
                    {
                        let d = Diagnostic::error(
                            "E0101",
                            "reference `return value` outlives its temporary root",
                            ast.span(node),
                        )
                        .label(ast.span(e), "view of a temporary value cannot be returned")
                        .help("bind the owning value to a local first, or return the owning value itself");
                        self.diags.push(d);
                    } else {
                        self.check_outlives("return value", &fn_info.ret, 0, e, ast.span(node), true);
                    }
                    self.walk_expr(e, fn_info, None);
                }
            }
            ExprKind::If { let_pat, cond, then_block, else_branch } => {
                self.walk_expr(cond, fn_info, None);
                if let Some(pat) = let_pat {
                    self.push_scope();
                    let roots = self.stored_roots(cond);
                    let mut ids = Vec::new();
                    self.collect_pat_locals(pat, &mut ids);
                    for id in ids {
                        let meta = self.meta_for_local(id);
                        if let Some(meta) = meta {
                            self.metas.insert(id, meta);
                            self.scopes.last_mut().unwrap().push(id);
                        }
                    }
                    self.register_pat_roots(pat, roots);
                    if let Some(b) = ast.block(then_block).cloned() {
                        self.walk_inner_block_same_scope(&b, fn_info);
                    }
                    self.pop_scope();
                } else if let Some(b) = ast.block(then_block).cloned() {
                    self.walk_block(&b, fn_info);
                }
                if let Some(e) = else_branch {
                    if let Some(b) = ast.block(e).cloned() {
                        self.walk_block(&b, fn_info);
                    } else {
                        self.walk_expr(e, fn_info, None);
                    }
                }
            }
            ExprKind::While { let_pat, cond, body, .. } => {
                self.walk_expr(cond, fn_info, None);
                if let Some(pat) = let_pat {
                    self.push_scope();
                    let roots = self.stored_roots(cond);
                    let mut ids = Vec::new();
                    self.collect_pat_locals(pat, &mut ids);
                    for id in ids {
                        let meta = self.meta_for_local(id);
                        if let Some(meta) = meta {
                            self.metas.insert(id, meta);
                            self.scopes.last_mut().unwrap().push(id);
                        }
                    }
                    self.register_pat_roots(pat, roots);
                    if let Some(b) = ast.block(body).cloned() {
                        self.walk_inner_block_same_scope(&b, fn_info);
                    }
                    self.pop_scope();
                } else if let Some(b) = ast.block(body).cloned() {
                    self.walk_block(&b, fn_info);
                }
            }
            ExprKind::Loop { body } => {
                if let Some(b) = ast.block(body).cloned() {
                    self.walk_block(&b, fn_info);
                }
            }
            ExprKind::For { iter, range_end, body, binding, .. } => {
                self.walk_expr(iter, fn_info, None);
                if let Some((e, _)) = range_end {
                    self.walk_expr(e, fn_info, None);
                }
                self.push_scope();
                // Bind loop variable(s) into the loop scope.
                let add_binding = |w: &mut Self, name: &str, span: Span| {
                    if let Some((i, l)) = w.checked.locals.iter().enumerate().find(|(_, l)| {
                        l.module == w.module && l.name == name && l.decl_span == span
                    }) {
                        let id = i as u32;
                        let meta = LocalMeta {
                            name: l.name.clone(),
                            ty: l.ty.clone(),
                            depth: w.depth,
                            is_param: false,
                            non_fixed: type_needs_stack(w.checked, &l.ty),
                            decl_span: l.decl_span,
                        };
                        w.metas.insert(id, meta);
                        w.scopes.last_mut().unwrap().push(id);
                    }
                };
                if !binding.first_wildcard {
                    add_binding(self, &binding.first.text, binding.first.span);
                }
                if let Some(second) = &binding.second {
                    if !binding.second_wildcard {
                        add_binding(self, &second.text, second.span);
                    }
                }
                if let Some(b) = ast.block(body).cloned() {
                    self.walk_inner_block_same_scope(&b, fn_info);
                }
                self.pop_scope();
            }
            ExprKind::Block(b) => {
                if let Some(bl) = ast.block(b).cloned() {
                    self.walk_block(&bl, fn_info);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.walk_expr(scrut, fn_info, None);
                let roots = self.stored_roots(scrut);
                for arm in arms {
                    if let Some(m) = ast.kind(arm).kind_match_arm() {
                        self.push_scope();
                        let mut ids = Vec::new();
                        self.collect_pat_locals(m.pat, &mut ids);
                        for id in ids {
                            let meta = self.meta_for_local(id);
                            if let Some(meta) = meta {
                                self.metas.insert(id, meta);
                                self.scopes.last_mut().unwrap().push(id);
                            }
                        }
                        self.register_pat_roots(m.pat, roots.clone());
                        self.walk_expr(m.body, fn_info, None);
                        self.pop_scope();
                    }
                }
            }
            ExprKind::ArrayLit(elems) => match elems {
                levy_ast::ArrayElems::List(es) => {
                    let span = ast.span(node);
                    self.check_recursive_ref_container("array", &es, span);
                    for e in es {
                        self.walk_expr(e, fn_info, None);
                    }
                }
                levy_ast::ArrayElems::Repeat(v, c) => {
                    let span = ast.span(node);
                    self.check_recursive_ref_container("array", &[v], span);
                    self.walk_expr(v, fn_info, None);
                    self.walk_expr(c, fn_info, None);
                }
            },
            ExprKind::Tuple(es) => {
                let span = ast.span(node);
                self.check_recursive_ref_container("tuple", &es, span);
                for e in es {
                    self.walk_expr(e, fn_info, None);
                }
            }
            ExprKind::StructLit { fields, .. } => {
                let mut vals = Vec::new();
                for &f in &fields {
                    if let NodeKind::FieldInit(fi) = ast.kind(f) {
                        vals.push(fi.value);
                    }
                }
                let span = ast.span(node);
                self.check_recursive_ref_container("struct", &vals, span);
                for &f in &fields {
                    if let NodeKind::FieldInit(fi) = ast.kind(f) {
                        self.walk_expr(fi.value, fn_info, None);
                    }
                }
            }
            ExprKind::Builtin(b) => match b {
                Builtin::Copy(e) => self.walk_expr(e, fn_info, None),
                Builtin::Spawn { args, .. } => {
                    for a in args {
                        self.walk_expr(a, fn_info, None);
                    }
                }
                Builtin::Default { .. } | Builtin::Sizeof(_) => {}
            },
            _ => {}
        }
    }

    fn walk_inner_block_same_scope(&mut self, block: &Block, fn_info: &levy_sema::types::FnInfo) {
        for &sid in &block.stmts {
            self.stmt_index += 1;
            self.walk_stmt(sid, fn_info);
        }
        if let Some(t) = block.tail {
            self.stmt_index += 1;
            self.walk_expr(t, fn_info, None);
        }
    }
}

fn is_place_expr(ast: &Ast, node: NodeId) -> bool {
    match ast.expr(node) {
        ExprKind::Path { .. }
        | ExprKind::Field { .. }
        | ExprKind::TupleIndex { .. }
        | ExprKind::Index { .. }
        | ExprKind::Unary { op: UnaryOp::Deref, .. } => true,
        _ => false,
    }
}

fn is_call_temp_view(ast: &Ast, checked: &CheckedProgram, module: usize, node: NodeId) -> bool {
    match ast.expr(node) {
        ExprKind::Slice { base, .. } => match ast.expr(*base) {
            ExprKind::Call { .. } => true,
            ExprKind::ArrayLit(_) => false, // M7 permits literal-backed slices in same block
            ExprKind::StructLit { .. } | ExprKind::Tuple(_) | ExprKind::If { .. } => true,
            _ => !is_place_expr(ast, *base),
        },
        ExprKind::Unary { op: UnaryOp::Addr | UnaryOp::AddrConst, expr } => {
            !is_place_expr(ast, *expr)
        }
        ExprKind::Builtin(Builtin::Copy(inner)) => {
            if is_ref_like(&checked.node_ty(module, node)) {
                is_call_temp_view(ast, checked, module, *inner)
            } else {
                false
            }
        }
        // A call returning a reference/slice is not itself a temporary view:
        // its roots are inferred from the call's reference arguments.
        ExprKind::Call { .. } => {
            let _ = (checked, module);
            false
        }
        _ => false,
    }
}

trait KindExt {
    fn kind_field_pat(&self) -> Option<&levy_ast::FieldPat>;
    fn kind_match_arm(&self) -> Option<&levy_ast::MatchArm>;
}

impl KindExt for NodeKind {
    fn kind_field_pat(&self) -> Option<&levy_ast::FieldPat> {
        match self {
            NodeKind::FieldPat(f) => Some(f),
            _ => None,
        }
    }
    fn kind_match_arm(&self) -> Option<&levy_ast::MatchArm> {
        match self {
            NodeKind::MatchArm(a) => Some(a),
            _ => None,
        }
    }
}
