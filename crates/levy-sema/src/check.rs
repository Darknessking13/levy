//! Name resolution, module scopes, and type checking for Levy (M3–M4).

use crate::loader::{ImportTarget, LoadedProgram};
use crate::types::*;
use levy_ast::*;
use levy_diag::{Diagnostic, Span};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug)]
enum ScopeItem {
    Def(DefId),
    Builtin(BuiltinKind),
}

#[derive(Default)]
struct ModuleScope {
    own: HashMap<String, DefId>,
    imported_items: HashMap<String, ScopeItem>,
    modules: HashMap<String, usize>,
    reexports: HashSet<String>,
    direct_paths: Vec<(Vec<Name>, usize)>,
}

impl ModuleScope {
    fn contains(&self, name: &str) -> bool {
        self.modules.contains_key(name) || self.own.contains_key(name) || self.imported_items.contains_key(name)
    }

    fn public_module(&self, name: &str) -> Option<usize> {
        self.modules.get(name).copied().filter(|_| self.reexports.contains(name))
    }

    fn public_item(&self, name: &str) -> Option<ScopeItem> {
        self.imported_items.get(name).copied().filter(|_| self.reexports.contains(name))
    }
}

struct ModulePathError<'a> {
    segment: &'a Name,
    private: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContractPhase {
    Requires,
    Ensures,
    EnsuresErr,
    LoopInvariant,
    LoopDecreases,
    Refinement,
}

#[derive(Clone)]
pub(crate) struct ContractCtx {
    pub phase: ContractPhase,
    pub clause: NodeId,
    pub ref_params: HashSet<LocalId>,
    pub err_ty: Option<Ty>,
    pub in_old: bool,
    pub suppress_deref: bool,
}

pub(crate) struct FnCtx {
    module: usize,
    fn_node: NodeId,
    ret: Ty,
    loop_depth: usize,
    defer_depth: usize,
    scopes: Vec<HashMap<String, LocalId>>,
    capture_outer: Option<CaptureOuter>,
    pub purity: Purity,
    pub contract: Option<ContractCtx>,
    pub self_def: Option<DefId>,
    pub in_assert: bool,
    /// When checking a type-level refinement predicate, enforce the
    /// decidable fragment (E0804) and disallow runtime-only operations.
    pub type_fragment: bool,
    /// Spec fn body validation (immutable lets + final expression only).
    pub spec_body: bool,
    moved: std::collections::HashSet<LocalId>,
    borrow_argument: Option<(NodeId, String)>,
}

impl FnCtx {
    pub(crate) fn new(module: usize, fn_node: NodeId, ret: Ty) -> FnCtx {
        FnCtx {
            module,
            fn_node,
            ret,
            loop_depth: 0,
            defer_depth: 0,
            scopes: vec![HashMap::new()],
            capture_outer: None,
            purity: Purity::Ordinary,
            contract: None,
            self_def: None,
            in_assert: false,
            type_fragment: false,
            spec_body: false,
            moved: std::collections::HashSet::new(),
            borrow_argument: None,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct CaptureOuter {
    pub outer_ids: std::collections::HashSet<LocalId>,
    pub captures: Vec<CaptureRecord>,
}

#[derive(Clone)]
pub(crate) struct CaptureRecord {
    pub local: LocalId,
    pub ty: Ty,
}

#[derive(Clone, Debug)]
pub(crate) struct CallableSubst {
    pub def: DefId,
    pub forward_capture_locals: Vec<LocalId>,
}

impl FnCtx {
    fn lookup_local(&self, name: &str) -> Option<LocalId> {
        for s in self.scopes.iter().rev() {
            if let Some(&id) = s.get(name) {
                return Some(id);
            }
        }
        None
    }
}

#[derive(Clone, Debug)]
struct PlaceInfo {
    ty: Ty,
    mutable: bool,
    is_const: bool,
    root_local: Option<LocalId>,
    root_name: Option<String>,
    decl_span: Span,
}

#[derive(Clone, Debug, Default)]
struct Coverage {
    wildcard: bool,
    variants: Vec<bool>,
    bools: [bool; 2],
    null: bool,
    some: bool,
    ok: bool,
    err: bool,
    some_inner: Option<Box<Coverage>>,
    ok_inner: Option<Box<Coverage>>,
    err_inner: Option<Box<Coverage>>,
    other: bool,
}

#[derive(Clone, Debug)]
struct PatBind {
    name: String,
    ty: Ty,
    span: Span,
    node: Option<NodeId>,
}

pub struct Sema {
    loaded: LoadedProgram,
    defs: Vec<Def>,
    locals: Vec<LocalInfo>,
    module_infos: Vec<CheckedModule>,
    module_scopes: Vec<ModuleScope>,
    diagnostics: Vec<Diagnostic>,
    alias_stack: Vec<DefId>,
    generic_scope: HashMap<String, GenericBinding>,
    allow_fn_type: bool,
    pending_instantiations: Vec<InstantiationRequest>,
    seen_instantiations: HashMap<String, DefId>,
    pending_call_meta: Vec<PendingCallMeta>,
    source_def_count: usize,
    callable_subst: Vec<HashMap<String, CallableSubst>>,
    closure_counter: usize,
    current_self_target: Option<(DefId, DefId)>,
    refinements: Vec<RefinementInfo>,
    type_locals: Vec<(String, LocalId)>,
    fragment_bad_span: Option<Span>,
    pool_type_checks: Vec<(Ty, Span)>,
    computed_thread_globals: std::collections::HashMap<u32, Vec<u32>>,
    /// Linkage metadata for functions declared inside `extern "lib" { ... }`
    /// blocks (whose member nodes are not top-level AST items).
    fn_linkage_overrides: HashMap<NodeId, FnLinkage>,
    fragment_bad_reason: Option<&'static str>,
    resolving_defs: HashSet<DefId>,
    fragment_depth: usize,
    fragment_locals: HashMap<String, LocalId>,
    local_constants: HashMap<LocalId, FragAtom>,
    fragment_results: Vec<FragmentResult>,
    struct_instantiations: HashMap<String, Vec<FieldInfo>>,
    enum_instantiations: HashMap<String, Vec<VariantInfo>>,
    refinement_inst_cache: HashMap<String, u32>,
}

pub fn check(loaded: LoadedProgram, initial: Vec<Diagnostic>) -> CheckedProgram {
    let mut s = Sema::new(loaded, initial);
    // An imported module may have recovered syntax errors. Avoid interpreting
    // placeholder nodes as valid declarations or reporting cascading errors.
    if !levy_diag::has_errors(&s.diagnostics) {
        s.run();
    }
    let mut seen = std::collections::HashSet::new();
    s.diagnostics.retain(|d| {
        seen.insert((
            d.code.clone(),
            d.message.clone(),
            d.span,
            format!("{:?}|{:?}|{:?}|{:?}", d.severity, d.labels, d.notes, d.helps),
        ))
    });
    CheckedProgram {
        loaded: s.loaded,
        modules: s.module_infos,
        source_def_count: s.source_def_count,
        defs: s.defs,
        locals: s.locals,
        diagnostics: s.diagnostics,
        refinements: s.refinements,
        thread_globals: s.computed_thread_globals,
        fragment_results: s.fragment_results,
        struct_instantiations: s.struct_instantiations,
        enum_instantiations: s.enum_instantiations,
    }
}

impl Sema {
    fn new(loaded: LoadedProgram, diagnostics: Vec<Diagnostic>) -> Sema {
        let mut module_infos = Vec::new();
        let mut module_scopes = Vec::new();
        for m in &loaded.modules {
            let n = m.ast.nodes.len();
            module_infos.push(CheckedModule {
                source: m.source,
                display_name: m.display_name.clone(),
                module_path: m.module_path.clone(),
                is_builtin_std: m.is_builtin_std,
                node_types: vec![Ty::Error; n],
                resolutions: vec![Resolution::None; n],
                node_generic_args: vec![None; n],
                node_consts: vec![None; n],
                node_mono_info: vec![None; n],
                source_text: m.source_text.clone(),
            });
            module_scopes.push(ModuleScope::default());
        }
        Sema {
            loaded,
            defs: Vec::new(),
            locals: Vec::new(),
            module_infos,
            module_scopes,
            diagnostics,
            alias_stack: Vec::new(),
            generic_scope: HashMap::new(),
            allow_fn_type: false,
            pending_instantiations: Vec::new(),
            seen_instantiations: HashMap::new(),
            pending_call_meta: Vec::new(),
            source_def_count: 0,
            callable_subst: Vec::new(),
            closure_counter: 0,
            current_self_target: None,
            refinements: Vec::new(),
            type_locals: Vec::new(),
            fragment_bad_span: None,
            pool_type_checks: Vec::new(),
            computed_thread_globals: std::collections::HashMap::new(),
            fn_linkage_overrides: HashMap::new(),
            fragment_bad_reason: None,
            resolving_defs: HashSet::new(),
            fragment_depth: 0,
            fragment_locals: HashMap::new(),
            local_constants: HashMap::new(),
            fragment_results: Vec::new(),
            struct_instantiations: HashMap::new(),
            enum_instantiations: HashMap::new(),
            refinement_inst_cache: HashMap::new(),
        }
    }

    fn err(&mut self, code: &str, msg: impl Into<String>, span: Span) {
        self.diagnostics.push(Diagnostic::error(code, msg, span));
    }

    fn not_impl(&mut self, milestone: &str, what: &str, span: Span) {
        self.err(
            "E1009",
            format!("not yet implemented (milestone {}): {}", milestone, what),
            span,
        );
    }

    fn set_ty(&mut self, module: usize, node: NodeId, ty: Ty) {
        let idx = node.0 as usize;
        if idx < self.module_infos[module].node_types.len() {
            self.module_infos[module].node_types[idx] = ty;
        }
    }

    fn set_res(&mut self, module: usize, node: NodeId, res: Resolution) {
        let idx = node.0 as usize;
        if idx < self.module_infos[module].resolutions.len() {
            self.module_infos[module].resolutions[idx] = res;
        }
    }

    fn ty_string(&self, ty: &Ty) -> String {
        ty_to_string(ty, &self.defs)
    }

    fn new_local(
        &mut self,
        module: usize,
        fn_node: Option<NodeId>,
        name: String,
        ty: Ty,
        mutable: bool,
        is_const: bool,
        decl_span: Span,
    ) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(LocalInfo {
            name,
            ty,
            mutable,
            is_const,
            decl_span,
            module,
            fn_node,
        });
        id
    }

    // ------------------------------------------------------------------
    // Pipeline phases
    // ------------------------------------------------------------------

    fn run(&mut self) {
        self.register_own_items();
        self.process_imports();
        self.report_unsupported_items();
        self.resolve_generic_params();
        self.resolve_aliases();
        self.resolve_decls();
        self.check_pool_element_types();
        self.validate_m14_types();
        self.check_ffi_boundaries();
        self.check_defaults_and_bodies();
        self.validate_m14_locals();
        self.validate_all_spec_bodies();
        self.check_refinements();
        self.source_def_count = self.defs.len();
        self.process_instantiations();
        // Monomorphization may introduce concrete refinement type instances
        // (cloned ASTs resolve new RefinementInfo entries); validate them too
        // now that const/value parameters are concrete. Identical diagnostics
        // are deduplicated by the caller.
        self.validate_all_spec_bodies();
        self.check_refinements();
        self.check_pool_element_types();
        self.check_contract_error_rules();
        self.check_m9_rules();
    }

    fn check_pool_element_types(&mut self) {
        let checks = std::mem::take(&mut self.pool_type_checks);
        for (ty, span) in checks {
            if let Ty::Pool(inner) = ty.strip_refined() {
                if !self.ty_is_fixed(inner) {
                    let inner_s = self.ty_string(inner);
                    self.err(
                        "E1004",
                        format!(
                            "`Pool[T]` requires a fixed-size element type, but `{}` is not Fixed",
                            inner_s
                        ),
                        span,
                    );
                }
            }
        }
    }

    fn register_own_items(&mut self) {
        let nmods = self.loaded.modules.len();
        for m in 0..nmods {
            if self.loaded.modules[m].is_builtin_std {
                continue;
            }
            let items = self.loaded.modules[m].ast.items.clone();
            let mut register_defs: Vec<(NodeId, String, bool, Span, Option<FnLinkage>)> = Vec::new();
            for id in items {
                let (name, is_pub) = {
                    let ast = &self.loaded.modules[m].ast;
                    match ast.kind(id) {
                        NodeKind::Fn(f) => (f.name.text.clone(), f.is_pub),
                        NodeKind::Struct(s) => (s.name.text.clone(), s.is_pub),
                        NodeKind::Enum(e) => (e.name.text.clone(), e.is_pub),
                        NodeKind::TypeAlias(t) => (t.name.text.clone(), t.is_pub),
                        NodeKind::Global(g) => (g.name.text.clone(), g.is_pub),
                        NodeKind::ExternBlock(eb) => {
                            let block = eb.clone();
                            let ast = &self.loaded.modules[m].ast;
                            for mid in block.members {
                                let NodeKind::Fn(f) = ast.kind(mid) else { continue };
                                let symbol = match &f.body {
                                    FnBody::ExternString(s, _) => Some(s.clone()),
                                    _ => None,
                                };
                                let linkage = FnLinkage::Extern {
                                    library: Some(block.abi.text.clone()),
                                    symbol,
                                };
                                register_defs.push((
                                    mid,
                                    f.name.text.clone(),
                                    true,
                                    ast.span(mid),
                                    Some(linkage),
                                ));
                            }
                            continue;
                        }
                        _ => continue,
                    }
                };
                let span = self.loaded.modules[m].ast.span(id);
                register_defs.push((id, name, is_pub, span, None));
            }
            for (id, name, is_pub, span, linkage) in register_defs {
                if let Some(l) = linkage {
                    self.fn_linkage_overrides.insert(id, l);
                }
                let def_id = DefId(self.defs.len() as u32);
                self.defs.push(Def {
                    module: m,
                    node: id,
                    name: name.clone(),
                    is_pub,
                    span,
                    kind: DefKind::Pending,
                    generics: Vec::new(),
                });
                if let Some(prev) = self.module_scopes[m].own.get(&name).copied() {
                    let prev_span = self.defs[prev.0 as usize].span;
                    let d = Diagnostic::error(
                        "E1002",
                        format!("duplicate declaration `{}` in module", name),
                        span,
                    )
                    .label(prev_span, "previous declaration here");
                    self.diagnostics.push(d);
                } else {
                    self.module_scopes[m].own.insert(name, def_id);
                }
            }
        }
    }

    fn process_imports(&mut self) {
        // A re-export binds the original definition or module ID. Resolve
        // dependencies first so diamonds and transitive exports work alike.
        for m in self.loaded.import_order.clone() {
            if self.loaded.modules[m].is_builtin_std {
                continue;
            }
            let import_ids = self.loaded.modules[m].ast.imports.clone();
            let targets = self.loaded.modules[m].import_targets.clone();
            for (i, imp_id) in import_ids.into_iter().enumerate() {
                let imp = match self.loaded.modules[m].ast.kind(imp_id) {
                    NodeKind::Import(x) => x.clone(),
                    _ => continue,
                };
                let target = match targets.get(i) {
                    Some(ImportTarget::Module(t)) => *t,
                    Some(ImportTarget::Reexport { module, prefix }) => match self.follow_exports(*module, &imp.path[*prefix..]) {
                        Ok(target) => target,
                        Err(error) => {
                            self.report_module_error(error);
                            continue;
                        }
                    },
                    _ => continue,
                };
                match &imp.spec {
                    ImportSpec::None | ImportSpec::Alias(_) => {
                        let alias = match &imp.spec {
                            ImportSpec::Alias(a) => a.clone(),
                            _ => imp
                                .path
                                .last()
                                .cloned()
                                .unwrap_or_else(|| Name::new("", imp.span)),
                        };
                        if alias.text.is_empty() {
                            continue;
                        }
                        if self.module_scopes[m].contains(&alias.text) {
                            self.err(
                                "E1002",
                                format!("duplicate import binding `{}`", alias.text),
                                alias.span,
                            );
                        } else {
                            let scope = &mut self.module_scopes[m];
                            if imp.is_pub { scope.reexports.insert(alias.text.clone()); }
                            if matches!(imp.spec, ImportSpec::None) && imp.path.len() > 1 {
                                scope.direct_paths.push((imp.path, target));
                            }
                            scope.modules.insert(alias.text, target);
                        }
                    }
                    ImportSpec::Items(items) => {
                        for item in items {
                            if self.module_scopes[m].contains(&item.text) {
                                self.err("E1002", format!("duplicate import binding `{}`", item.text), item.span);
                                continue;
                            }
                            if let Some(sub) = self.module_scopes[target].public_module(&item.text) {
                                self.module_scopes[m].modules.insert(item.text.clone(), sub);
                            } else if let Some(sc) = self.lookup_module_item(m, target, &item.text, item.span) {
                                self.module_scopes[m].imported_items.insert(item.text.clone(), sc);
                            } else { continue; }
                            if imp.is_pub { self.module_scopes[m].reexports.insert(item.text.clone()); }
                        }
                    }
                }
            }
        }
    }

    fn builtin_item(&mut self, std_name: &str, item: &str, span: Span) -> Option<ScopeItem> {
        if std_name == "io" {
            let b = match item {
                "print" => Some(BuiltinKind::Print),
                "println" => Some(BuiltinKind::Println),
                "eprintln" => Some(BuiltinKind::Eprintln),
                _ => None,
            };
            if let Some(b) = b {
                return Some(ScopeItem::Builtin(b));
            }
        }
        self.not_impl("M16", &format!("`std::{}::{}`", std_name, item), span);
        None
    }

    fn lookup_module_item(
        &mut self,
        from_module: usize,
        target: usize,
        item: &str,
        span: Span,
    ) -> Option<ScopeItem> {
        if self.loaded.modules[target].is_builtin_std {
            let std_name = self.loaded.modules[target]
                .module_path
                .get(1)
                .cloned()
                .unwrap_or_default();
            return self.builtin_item(&std_name, item, span);
        }
        if let Some(sc) = self.module_scopes[target].public_item(item) { return Some(sc); }
        let found = self.module_scopes[target].own.get(item).copied();
        match found {
            Some(def_id) => {
                let def = &self.defs[def_id.0 as usize];
                if def.module != from_module && !def.is_pub {
                    let mname = self.loaded.modules[target].module_path.join("::");
                    let d = Diagnostic::error(
                        "E1003",
                        format!("item `{}` in module `{}` is private", item, mname),
                        span,
                    );
                    self.diagnostics.push(d);
                    return None;
                }
                Some(ScopeItem::Def(def_id))
            }
            None => {
                if self.module_scopes[target].contains(item) {
                    self.err("E1003", format!("import `{item}` is private"), span);
                } else {
                    let mname = self.loaded.modules[target].module_path.join("::");
                    self.err(
                        "E1001",
                        format!("module `{}` has no item `{}`", mname, item),
                        span,
                    );
                }
                None
            }
        }
    }

    fn report_unsupported_items(&mut self) {
        let nmods = self.loaded.modules.len();
        for m in 0..nmods {
            let items = self.loaded.modules[m].ast.items.clone();
            for id in items {
                let span = self.loaded.modules[m].ast.span(id);
                match self.loaded.modules[m].ast.kind(id) {
                    NodeKind::Impl(_) => self.not_impl("M6", "`impl` blocks and methods", span),
                    _ => {}
                }
            }
        }
    }

    fn def_generic_nodes(&self, def_id: DefId) -> Vec<NodeId> {
        let def = &self.defs[def_id.0 as usize];
        match self.loaded.modules[def.module].ast.kind(def.node) {
            NodeKind::Fn(f) => f.generics.clone(),
            NodeKind::Struct(s) => s.generics.clone(),
            NodeKind::Enum(e) => e.generics.clone(),
            NodeKind::TypeAlias(t) => t.generics.clone(),
            _ => Vec::new(),
        }
    }

    fn resolve_generic_params(&mut self) {
        let count = self.defs.len();
        for i in 0..count {
            self.resolve_generic_params_for(DefId(i as u32));
        }
    }

    fn resolve_generic_params_for(&mut self, def_id: DefId) {
        let idx = def_id.0 as usize;
        if idx >= self.defs.len() {
            return;
        }
        if !self.defs[idx].generics.is_empty() {
            return;
        }
        let module = self.defs[idx].module;
        let nodes = self.def_generic_nodes(def_id);
        if nodes.is_empty() {
            return;
        }
        {
            let mut names: Vec<(String, GenericBinding, Span)> = Vec::new();
            for (idx, &g) in nodes.iter().enumerate() {
                let gp = match self.loaded.modules[module].ast.kind(g) {
                    NodeKind::GenericParam(gp) => gp.clone(),
                    _ => continue,
                };
                let (name, span, binding) = match &gp.kind {
                    GenericParamKind::Type { name, .. } => (
                        name.text.clone(),
                        name.span,
                        GenericBinding::Type {
                            owner: def_id,
                            index: idx as u32,
                            name: name.text.clone(),
                        },
                    ),
                    GenericParamKind::Const { name, .. } => (
                        name.text.clone(),
                        name.span,
                        GenericBinding::Const {
                            owner: def_id,
                            index: idx as u32,
                            name: name.text.clone(),
                            ty: IntTy::Usize,
                        },
                    ),
                };
                if names.iter().any(|(n, _, _)| *n == name) {
                    self.err(
                        "E1002",
                        format!("duplicate generic parameter `{}`", name),
                        span,
                    );
                }
                names.push((name, binding, span));
            }
            let saved = std::mem::replace(
                &mut self.generic_scope,
                names
                    .iter()
                    .map(|(n, b, _)| (n.clone(), b.clone()))
                    .collect(),
            );
            let saved_allow = self.allow_fn_type;
            self.allow_fn_type = true;
            let mut infos = Vec::new();
            for (idx, &g) in nodes.iter().enumerate() {
                let gp = match self.loaded.modules[module].ast.kind(g) {
                    NodeKind::GenericParam(gp) => gp.clone(),
                    _ => continue,
                };
                let span = gp.span;
                let (name, kind) = match &gp.kind {
                    GenericParamKind::Type { name, bound } => {
                        let b = bound.map(|b| self.resolve_type(module, b));
                        (
                            name.text.clone(),
                            GenericParamKindInfo::Type { bound: b },
                        )
                    }
                    GenericParamKind::Const { name, ty } => {
                        let t = self.resolve_type(module, *ty);
                        if !matches!(t.strip_refined(), Ty::Int(_) | Ty::Error) {
                            self.err(
                                "E1004",
                                format!("const generic parameter `{}` must have an integer type", name.text),
                                name.span,
                            );
                        }
                        (
                            name.text.clone(),
                            GenericParamKindInfo::Const { ty: t },
                        )
                    }
                };
                let _ = idx;
                infos.push(GenericParamInfo { name, kind, span });
            }
            self.allow_fn_type = saved_allow;
            self.generic_scope = saved;
            self.defs[idx].generics = infos;
        }
    }

    fn with_def_generics<R>(
        &mut self,
        def_id: DefId,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let generics = self.defs.get(def_id.0 as usize)
            .map(|d| d.generics.clone())
            .unwrap_or_default();
        let mut scope = HashMap::new();
        for (idx, g) in generics.iter().enumerate() {
            let binding = match &g.kind {
                GenericParamKindInfo::Type { .. } => GenericBinding::Type {
                    owner: def_id,
                    index: idx as u32,
                    name: g.name.clone(),
                },
                GenericParamKindInfo::Const { ty } => GenericBinding::Const {
                    owner: def_id,
                    index: idx as u32,
                    name: g.name.clone(),
                    ty: ty.strip_refined().as_int().unwrap_or(IntTy::Usize),
                },
            };
            scope.insert(g.name.clone(), binding);
        }
        let saved = std::mem::replace(&mut self.generic_scope, scope);
        let r = f(self);
        self.generic_scope = saved;
        r
    }

    fn resolve_aliases(&mut self) {
        let count = self.defs.len();
        for i in 0..count {
            if matches!(self.defs[i].kind, DefKind::Pending) {
                let module = self.defs[i].module;
                let node = self.defs[i].node;
                let is_alias = matches!(
                    self.loaded.modules[module].ast.kind(node),
                    NodeKind::TypeAlias(_)
                );
                if is_alias {
                    let _ = self.resolve_alias_def(DefId(i as u32));
                }
            }
        }
    }

    fn resolve_alias_def(&mut self, def_id: DefId) -> Ty {
        if let DefKind::Alias(t) = &self.defs[def_id.0 as usize].kind {
            return t.clone();
        }
        if self.alias_stack.contains(&def_id) {
            let def = &self.defs[def_id.0 as usize];
            let module = def.module;
            let span = def.span;
            let name = def.name.clone();
            self.err(
                "E1001",
                format!("cyclic type alias `{}`", name),
                span,
            );
            let _ = module;
            return Ty::Error;
        }
        let module = self.defs[def_id.0 as usize].module;
        let node = self.defs[def_id.0 as usize].node;
        let decl = match self.loaded.modules[module].ast.kind(node) {
            NodeKind::TypeAlias(t) => t.clone(),
            _ => return Ty::Error,
        };
        self.alias_stack.push(def_id);
        let ty = self.with_def_generics(def_id, |s| s.resolve_type(module, decl.ty));
        self.alias_stack.pop();
        self.defs[def_id.0 as usize].kind = DefKind::Alias(ty.clone());
        ty
    }

    // ------------------------------------------------------------------
    // M14: Flat / Send classification and cyclic queue static check
    // ------------------------------------------------------------------

    fn flat_violation(&self, ty: &Ty, seen: &mut Vec<crate::types::DefId>) -> Option<String> {
        match ty.strip_refined() {
            Ty::Ref { is_const, inner } => Some(format!(
                "{}reference `&{}{}`",
                "",
                if *is_const { "const " } else { "" },
                self.ty_string(inner)
            )),
            Ty::Slice { is_const, inner } => Some(format!(
                "slice `[:]{}{}`",
                if *is_const { "const " } else { "" },
                self.ty_string(inner)
            )),
            Ty::Pool(inner) => Some(format!("`Pool[{}]`", self.ty_string(inner))),
            Ty::CPtr => Some("raw pointer `c_ptr`".to_string()),
            Ty::Fn { .. } => Some("function values".to_string()),
            Ty::Array { elem, .. } => self.flat_violation(elem, seen),
            Ty::ArraySeq { elem, .. } => self.flat_violation(elem, seen),
            Ty::Optional(inner) => self.flat_violation(inner, seen),
            Ty::ErrorUnion(a, b) => self.flat_violation(a, seen).or_else(|| self.flat_violation(b, seen)),
            Ty::Tuple(ts) => ts.iter().find_map(|t| self.flat_violation(t, seen)),
            Ty::Struct { def, args } => {
                if seen.contains(def) { return None; }
                seen.push(*def);
                let r = match self.defs.get(def.0 as usize).map(|d| &d.kind) {
                    Some(DefKind::Struct(info)) => fields_with_args(&info.fields, *def, args)
                        .iter().find_map(|f| self.flat_violation(&f.ty, seen)),
                    _ => None,
                };
                seen.pop();
                r
            }
            Ty::Enum { def, args, .. } => {
                if seen.contains(def) { return None; }
                seen.push(*def);
                let r = match self.defs.get(def.0 as usize).map(|d| &d.kind) {
                    Some(DefKind::Enum(info)) => variants_with_args(&info.variants, *def, args)
                        .iter().find_map(|v| match &v.kind {
                            VariantKindInfo::Unit => None,
                            VariantKindInfo::Tuple(ts) => ts.iter().find_map(|t| self.flat_violation(t, seen)),
                            VariantKindInfo::Struct(fs) => fs.iter().find_map(|f| self.flat_violation(&f.ty, seen)),
                        }),
                    _ => None,
                };
                seen.pop();
                r
            }
            Ty::Queue(inner) => self.flat_violation(inner, seen),
            Ty::Sender(inner) => self.flat_violation(inner, seen),
            Ty::Receiver(inner) => self.flat_violation(inner, seen),
            _ => None,
        }
    }

    fn type_contains_queue_payload(&self, ty: &Ty, target: &Ty, seen: &mut Vec<crate::types::DefId>) -> bool {
        match ty.strip_refined() {
            Ty::Queue(inner) => {
                if inner.as_ref().strip_refined() == target.strip_refined() {
                    return true;
                }
                self.type_contains_queue_payload(inner, target, seen)
            }
            Ty::Sender(inner) | Ty::Receiver(inner) => {
                if inner.as_ref().strip_refined() == target.strip_refined() {
                    return true;
                }
                self.type_contains_queue_payload(inner, target, seen)
            }
            Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } => {
                self.type_contains_queue_payload(elem, target, seen)
            }
            Ty::Optional(inner) => self.type_contains_queue_payload(inner, target, seen),
            Ty::ErrorUnion(a, b) => {
                self.type_contains_queue_payload(a, target, seen)
                    || self.type_contains_queue_payload(b, target, seen)
            }
            Ty::Tuple(ts) => ts.iter().any(|t| self.type_contains_queue_payload(t, target, seen)),
            Ty::Struct { def, args } => {
                if seen.contains(def) { return false; }
                seen.push(*def);
                let r = match self.defs.get(def.0 as usize).map(|d| &d.kind) {
                    Some(DefKind::Struct(info)) => fields_with_args(&info.fields, *def, args)
                        .iter().any(|f| self.type_contains_queue_payload(&f.ty, target, seen)),
                    _ => false,
                };
                seen.pop();
                r
            }
            Ty::Enum { def, args, .. } => {
                if seen.contains(def) { return false; }
                seen.push(*def);
                let r = match self.defs.get(def.0 as usize).map(|d| &d.kind) {
                    Some(DefKind::Enum(info)) => variants_with_args(&info.variants, *def, args)
                        .iter().any(|v| match &v.kind {
                            VariantKindInfo::Unit => false,
                            VariantKindInfo::Tuple(ts) => ts.iter().any(|t| self.type_contains_queue_payload(t, target, seen)),
                            VariantKindInfo::Struct(fs) => fs.iter().any(|f| self.type_contains_queue_payload(&f.ty, target, seen)),
                        }),
                    _ => false,
                };
                seen.pop();
                r
            }
            _ => false,
        }
    }

    fn is_cyclic_queue_ty(&self, inner: &Ty) -> bool {
        // A queue payload is cyclic only when it can reach the same queue type
        // again (e.g. `struct M { q: Queue[M] }`). Finite nested handles such
        // as `Queue[Queue[Reply]]` are legal reply-queue messages.
        self.type_contains_queue_payload(inner, inner, &mut Vec::new())
    }

    /// Validate Flatness of thread-crossing types and reject cyclic queues.
    #[allow(dead_code)]
    fn validate_type_m14(&mut self, ty: &Ty, span: Span, what: &str, require_flat: bool) {
        self.validate_queue_cycles(ty, span);
        if require_flat {
            if let Some(reason) = self.flat_violation(ty, &mut Vec::new()) {
                self.err(
                    "E1004",
                    format!(
                        "{} `{}` is not Flat (Send): contains {}",
                        what,
                        self.ty_string(ty),
                        reason
                    ),
                    span,
                );
            }
        }
    }

    fn validate_queue_cycles(&mut self, ty: &Ty, span: Span) {
        let mut seen = Vec::new();
        self.validate_queue_cycles_inner(ty, span, &mut seen);
    }

    fn validate_queue_cycles_inner(&mut self, ty: &Ty, span: Span, seen: &mut Vec<crate::types::DefId>) {
        match ty.strip_refined() {
            Ty::Queue(inner) => {
                if self.is_cyclic_queue_ty(inner) {
                    let msg = format!(
                        "cyclic queue type `{}`: `Queue[T]` cannot transitively contain `Queue[T]`",
                        self.ty_string(ty)
                    );
                    if !self.diagnostics.iter().any(|d| d.message == msg) {
                        self.err("E1004", msg, span);
                    }
                    return;
                }
                self.validate_queue_cycles_inner(inner, span, seen);
            }
            Ty::Sender(inner) | Ty::Receiver(inner) => {
                self.validate_queue_cycles_inner(inner, span, seen);
            }
            Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } | Ty::Optional(elem) => {
                self.validate_queue_cycles_inner(elem, span, seen)
            }
            Ty::ErrorUnion(a, b) => {
                self.validate_queue_cycles_inner(a, span, seen);
                self.validate_queue_cycles_inner(b, span, seen);
            }
            Ty::Tuple(ts) => for t in ts { self.validate_queue_cycles_inner(t, span, seen); },
            Ty::Struct { def, args } => {
                if seen.contains(def) { return; }
                seen.push(*def);
                if let Some(DefKind::Struct(info)) = self.defs.get(def.0 as usize).map(|d| d.kind.clone()) {
                    for f in fields_with_args(&info.fields, *def, args) {
                        self.validate_queue_cycles_inner(&f.ty, f.span, seen);
                    }
                }
                seen.pop();
            }
            Ty::Enum { def, args, .. } => {
                if seen.contains(def) { return; }
                seen.push(*def);
                if let Some(DefKind::Enum(info)) = self.defs.get(def.0 as usize).map(|d| d.kind.clone()) {
                    for v in variants_with_args(&info.variants, *def, args) {
                        match v.kind {
                            VariantKindInfo::Unit => {}
                            VariantKindInfo::Tuple(ts) => for t in ts { self.validate_queue_cycles_inner(&t, v.span, seen); },
                            VariantKindInfo::Struct(fs) => for f in fs { self.validate_queue_cycles_inner(&f.ty, f.span, seen); },
                        }
                    }
                }
                seen.pop();
            }
            _ => {}
        }
    }

    fn validate_flat_queues_ty(&mut self, ty: &Ty, span: Span, seen: &mut Vec<crate::types::DefId>) {
        match ty.strip_refined() {
            Ty::Queue(inner) | Ty::Sender(inner) | Ty::Receiver(inner) => {
                if let Some(reason) = self.flat_violation(inner, &mut Vec::new()) {
                    let msg = format!(
                        "queue element type `{}` is not Flat (Send): contains {}",
                        self.ty_string(inner),
                        reason
                    );
                    if !self.diagnostics.iter().any(|d| d.message == msg) {
                        self.err("E1004", msg, span);
                    }
                }
                self.validate_flat_queues_ty(inner, span, seen);
            }
            Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } | Ty::Optional(elem) => {
                self.validate_flat_queues_ty(elem, span, seen);
            }
            Ty::ErrorUnion(a, b) => {
                self.validate_flat_queues_ty(a, span, seen);
                self.validate_flat_queues_ty(b, span, seen);
            }
            Ty::Tuple(ts) => for t in ts { self.validate_flat_queues_ty(t, span, seen); },
            Ty::Struct { def, args } => {
                if seen.contains(def) { return; }
                seen.push(*def);
                if let Some(DefKind::Struct(info)) = self.defs.get(def.0 as usize).map(|d| d.kind.clone()) {
                    for f in fields_with_args(&info.fields, *def, args) {
                        self.validate_flat_queues_ty(&f.ty, f.span, seen);
                    }
                }
                seen.pop();
            }
            Ty::Enum { def, args, .. } => {
                if seen.contains(def) { return; }
                seen.push(*def);
                if let Some(DefKind::Enum(info)) = self.defs.get(def.0 as usize).map(|d| d.kind.clone()) {
                    for v in variants_with_args(&info.variants, *def, args) {
                        match v.kind {
                            VariantKindInfo::Unit => {}
                            VariantKindInfo::Tuple(ts) => for t in ts { self.validate_flat_queues_ty(&t, v.span, seen); },
                            VariantKindInfo::Struct(fs) => for f in fs { self.validate_flat_queues_ty(&f.ty, f.span, seen); },
                        }
                    }
                }
                seen.pop();
            }
            Ty::Ref { inner, .. } | Ty::Slice { inner, .. } | Ty::Pool(inner) | Ty::Handle(inner) => {
                self.validate_flat_queues_ty(inner, span, seen);
            }
            _ => {}
        }
    }

    fn validate_m14_locals(&mut self) {
        let locals: Vec<(Ty, Span)> = self.locals.iter().map(|l| (l.ty.clone(), l.decl_span)).collect();
        for (ty, span) in locals {
            self.validate_flat_queues_ty(&ty, span, &mut Vec::new());
            self.validate_queue_cycles(&ty, span);
        }
        let defs = self.defs.clone();
        for d in defs.iter() {
            match &d.kind {
                DefKind::Struct(info) => {
                    for f in &info.fields {
                        self.validate_flat_queues_ty(&f.ty, f.span, &mut Vec::new());
                    }
                }
                DefKind::Enum(info) => {
                    for v in &info.variants {
                        match &v.kind {
                            VariantKindInfo::Unit => {}
                            VariantKindInfo::Tuple(ts) => for t in ts { self.validate_flat_queues_ty(t, v.span, &mut Vec::new()); },
                            VariantKindInfo::Struct(fs) => for f in fs { self.validate_flat_queues_ty(&f.ty, f.span, &mut Vec::new()); },
                        }
                    }
                }
                DefKind::Global(info) => {
                    if let Some(t) = &info.ty {
                        self.validate_flat_queues_ty(t, info.span, &mut Vec::new());
                    }
                }
                DefKind::Fn(info) => {
                    self.validate_flat_queues_ty(&info.ret, info.signature_span, &mut Vec::new());
                }
                _ => {}
            }
        }
    }

    fn validate_m14_types(&mut self) {
        let defs = self.defs.clone();
        for d in defs.iter() {
            match &d.kind {
                DefKind::Fn(info) => {
                    for p in &info.params {
                        self.validate_flat_queues_ty(&p.ty, p.span, &mut Vec::new());
                        self.validate_queue_cycles(&p.ty, p.span);
                        if info.is_thread {
                            // Worker parameters cross the spawn boundary.
                            let reason_ty = match p.ty.strip_refined() {
                                Ty::Queue(_) | Ty::Sender(_) | Ty::Receiver(_) => {
                                    // Queue handles themselves are Flat only when
                                    // their payload is Flat; checked above already.
                                    None
                                }
                                _ => self.flat_violation(&p.ty, &mut Vec::new()),
                            };
                            if let Some(reason) = reason_ty {
                                let msg = format!(
                                    "thread argument type `{}` is not Flat (Send): contains {}",
                                    self.ty_string(&p.ty),
                                    reason
                                );
                                self.err("E1004", msg, p.span);
                            }
                        }
                    }
                    self.validate_queue_cycles(&info.ret, info.span);
                }
                DefKind::Struct(info) => {
                    for f in &info.fields {
                        self.validate_queue_cycles(&f.ty, f.span);
                    }
                }
                DefKind::Enum(info) => {
                    for v in &info.variants {
                        match &v.kind {
                            VariantKindInfo::Unit => {}
                            VariantKindInfo::Tuple(ts) => for t in ts { self.validate_queue_cycles(t, v.span); },
                            VariantKindInfo::Struct(fs) => for f in fs { self.validate_queue_cycles(&f.ty, f.span); },
                        }
                    }
                }
                DefKind::Global(info) => {
                    if let Some(t) = &info.ty {
                        self.validate_queue_cycles(t, info.span);
                    }
                }
                _ => {}
            }
        }
    }

    fn resolve_decls(&mut self) {
        let count = self.defs.len();
        for i in 0..count {
            let id = DefId(i as u32);
            if matches!(self.defs[i].kind, DefKind::Pending) {
                self.ensure_def_resolved(id);
            }
        }
    }

    fn ensure_def_resolved(&mut self, def_id: DefId) {
        let idx = def_id.0 as usize;
        if idx >= self.defs.len() {
            return;
        }
        if !matches!(self.defs[idx].kind, DefKind::Pending) {
            return;
        }
        if !self.resolving_defs.insert(def_id) {
            return;
        }
        self.resolve_generic_params_for(def_id);
        let module = self.defs[idx].module;
        let node = self.defs[idx].node;
        let kind = match self.loaded.modules[module].ast.kind(node).clone() {
            NodeKind::Fn(_) => self.resolve_fn_sig(def_id, module, node).map(|k| (idx, k)),
            NodeKind::Struct(_) => self.resolve_struct(def_id, module, node).map(|k| (idx, k)),
            NodeKind::Enum(_) => self.resolve_enum(def_id, module, node).map(|k| (idx, k)),
            NodeKind::TypeAlias(_) => {
                let t = self.resolve_alias_def(def_id);
                Some((idx, DefKind::Alias(t)))
            }
            NodeKind::Global(_) => self.resolve_global(module, node).map(|k| (idx, k)),
            _ => None,
        };
        if let Some((slot, k)) = kind {
            if matches!(self.defs[slot].kind, DefKind::Pending) {
                self.defs[slot].kind = k;
            }
        }
        self.resolving_defs.remove(&def_id);
    }

    fn resolve_struct(&mut self, def_id: DefId, module: usize, node: NodeId) -> Option<DefKind> {
        let decl = match self.loaded.modules[module].ast.kind(node) {
            NodeKind::Struct(s) => s.clone(),
            _ => return None,
        };
        let fields = self.with_def_generics(def_id, |s| {
            let mut out: Vec<FieldInfo> = Vec::new();
            for &fid in &decl.fields {
                let f = match s.loaded.modules[module].ast.kind(fid) {
                    NodeKind::Field(f) => f.clone(),
                    _ => continue,
                };
                if out.iter().any(|x| x.name == f.name.text) {
                    s.err(
                        "E1002",
                        format!("duplicate field `{}` in struct `{}`", f.name.text, decl.name.text),
                        f.name.span,
                    );
                }
                let ty = s.resolve_type(module, f.ty);
                out.push(FieldInfo {
                    name: f.name.text.clone(),
                    ty,
                    is_pub: f.is_pub,
                    default: f.default,
                    span: f.span,
                });
            }
            out
        });
        Some(DefKind::Struct(StructInfo {
            name: decl.name.text.clone(),
            is_extern: decl.is_extern,
            fields,
            span: decl.span,
            node,
        }))
    }

    fn resolve_enum(&mut self, def_id: DefId, module: usize, node: NodeId) -> Option<DefKind> {
        let decl = match self.loaded.modules[module].ast.kind(node) {
            NodeKind::Enum(e) => e.clone(),
            _ => return None,
        };
        let variants = self.with_def_generics(def_id, |s| {
            let mut out: Vec<VariantInfo> = Vec::new();
            for &vid in &decl.variants {
                let v = match s.loaded.modules[module].ast.kind(vid) {
                    NodeKind::Variant(v) => v.clone(),
                    _ => continue,
                };
                if out.iter().any(|x| x.name == v.name.text) {
                    s.err(
                        "E1002",
                        format!("duplicate variant `{}` in enum `{}`", v.name.text, decl.name.text),
                        v.name.span,
                    );
                    continue;
                }
                let kind = match &v.fields {
                    VariantFields::Unit => VariantKindInfo::Unit,
                    VariantFields::Tuple(ts) => {
                        let tys = ts.iter().map(|&t| s.resolve_type(module, t)).collect();
                        VariantKindInfo::Tuple(tys)
                    }
                    VariantFields::Struct(fs) => {
                        let mut out_fields: Vec<FieldInfo> = Vec::new();
                        for &fid in fs {
                            let f = match s.loaded.modules[module].ast.kind(fid) {
                                NodeKind::Field(f) => f.clone(),
                                _ => continue,
                            };
                            if out_fields.iter().any(|x| x.name == f.name.text) {
                                s.err(
                                    "E1002",
                                    format!("duplicate field `{}` in variant `{}`", f.name.text, v.name.text),
                                    f.name.span,
                                );
                            }
                            let ty = s.resolve_type(module, f.ty);
                            out_fields.push(FieldInfo {
                                name: f.name.text.clone(),
                                ty,
                                is_pub: f.is_pub,
                                default: f.default,
                                span: f.span,
                            });
                        }
                        VariantKindInfo::Struct(out_fields)
                    }
                };
                out.push(VariantInfo {
                    name: v.name.text.clone(),
                    kind,
                    span: v.span,
                });
            }
            out
        });
        Some(DefKind::Enum(EnumInfo {
            name: decl.name.text.clone(),
            variants,
            span: decl.span,
            node,
        }))
    }

    fn resolve_fn_sig(&mut self, def_id: DefId, module: usize, node: NodeId) -> Option<DefKind> {
        let decl = match self.loaded.modules[module].ast.kind(node) {
            NodeKind::Fn(f) => f.clone(),
            _ => return None,
        };
        match &decl.modifier {
            FnModifier::None => {}
            FnModifier::Extern(_, _) | FnModifier::Export(_, _) => {}
            FnModifier::Thread(_sp) => {}
        }
        if decl.purity == Purity::Spec {
            if let Some(first) = decl.contracts.first() {
                self.err(
                    "E1001",
                    "`spec fn` cannot declare function contracts",
                    first.keyword_span,
                );
            }
        }
        if let Some(sp_node) = decl.self_param {
            let sp = self.loaded.modules[module].ast.span(sp_node);
            self.not_impl("M6", "methods with `self`", sp);
        }
        let fn_node_opt = Some(node);
        let saved_type_locals = std::mem::take(&mut self.type_locals);
        let (params, ret) = self.with_def_generics(def_id, |s| {
            let mut params: Vec<ParamInfo> = Vec::new();
            for &pid in &decl.params {
                let p = match s.loaded.modules[module].ast.kind(pid) {
                    NodeKind::Param(p) => p.clone(),
                    _ => continue,
                };
                if params.iter().any(|x| x.name == p.name.text) {
                    s.err(
                        "E1002",
                        format!("duplicate parameter `{}`", p.name.text),
                        p.name.span,
                    );
                }
                if let Some(d) = p.default {
                    let sp = s.loaded.modules[module].ast.span(d);
                    s.not_impl("M5", "parameter default values", sp);
                }
                let ty = s.resolve_type(module, p.ty);
                s.set_ty(module, pid, ty.clone());
                let local = s.new_local(
                    module,
                    fn_node_opt,
                    p.name.text.clone(),
                    ty.clone(),
                    p.is_var,
                    false,
                    p.name.span,
                );
                s.type_locals.push((p.name.text.clone(), local));
                s.set_res(module, pid, Resolution::Local(local));
                params.push(ParamInfo {
                    name: p.name.text.clone(),
                    ty,
                    is_var: p.is_var,
                    default: p.default,
                    span: p.span,
                    local,
                });
            }
            let ret = decl.ret.map(|r| s.resolve_type(module, r)).unwrap_or(Ty::Unit);
            (params, ret)
        });
        self.type_locals = saved_type_locals;
        let is_thread = matches!(decl.modifier, FnModifier::Thread(_));
        if is_thread {
            if !decl.generics.is_empty() {
                let sp = self.loaded.modules[module].ast.span(decl.generics[0]);
                self.err(
                    "E1004",
                    format!("`thread fn` worker `{}` cannot have generic parameters", decl.name.text),
                    sp,
                );
            }
            if !matches!(ret, Ty::Unit | Ty::Never | Ty::Error) {
                self.err(
                    "E1004",
                    format!("`thread fn` worker `{}` must return `()`", decl.name.text),
                    decl.signature_span,
                );
            }
        }
        let linkage = if let Some(l) = self.fn_linkage_overrides.get(&node).cloned() {
            l
        } else {
            match &decl.modifier {
                FnModifier::None | FnModifier::Thread(_) => FnLinkage::Normal,
                FnModifier::Extern(lib, _) => {
                    let symbol = match &decl.body {
                        FnBody::ExternString(s, _) => Some(s.clone()),
                        _ => None,
                    };
                    FnLinkage::Extern { library: lib.clone(), symbol }
                }
                FnModifier::Export(sym, _) => FnLinkage::Export { symbol: sym.clone() },
            }
        };
        if !decl.generics.is_empty() && linkage.is_ffi() {
            self.err(
                "E1004",
                format!("FFI function `{}` cannot be generic", decl.name.text),
                decl.name.span,
            );
        }
        let body = match &decl.body {
            FnBody::Block(b) => {
                if linkage.is_extern() {
                    self.err(
                        "E1004",
                        format!("`extern` function `{}` cannot have a Levy body", decl.name.text),
                        decl.span,
                    );
                    None
                } else {
                    Some(*b)
                }
            }
            FnBody::ExternString(_, sp) => {
                if !linkage.is_extern() {
                    self.err(
                        "E1004",
                        format!(
                            "symbol body `= \"...\"` is only allowed on `extern fn` (`{}`)",
                            decl.name.text
                        ),
                        *sp,
                    );
                }
                None
            }
            FnBody::None => {
                if linkage.is_export() {
                    self.err(
                        "E1004",
                        format!("`export` function `{}` must have a body", decl.name.text),
                        decl.span,
                    );
                }
                None
            }
        };
        if body.is_none() && !linkage.is_ffi() && !matches!(decl.body, FnBody::ExternString(..)) {
            self.err(
                "E1001",
                format!("function `{}` has no body", decl.name.text),
                decl.span,
            );
        }
        Some(DefKind::Fn(FnInfo {
            is_thread,
            name: decl.name.text.clone(),
            contract_name: None,
            params,
            ret,
            is_recursive: decl.is_recursive,
            body,
            purity: decl.purity,
            span: decl.span,
            signature_span: decl.signature_span,
            linkage,
        }))
    }

    fn check_ffi_boundaries(&mut self) {
        let count = self.defs.len();
        for i in 0..count {
            let kind = self.defs[i].kind.clone();
            match kind {
                DefKind::Struct(info) if info.is_extern => {
                    for f in &info.fields {
                        if f.ty.is_error() {
                            continue;
                        }
                        let mut seen = std::collections::HashSet::new();
                        if let Some(reason) = self.ffi_type_error(&f.ty, &mut seen) {
                            self.err(
                                "E1004",
                                format!(
                                    "field `{}` of `extern struct {}` has type `{}`, which is not allowed across an FFI boundary: {}",
                                    f.name,
                                    info.name,
                                    ty_to_string(&f.ty, &self.defs),
                                    reason
                                ),
                                f.span,
                            );
                        }
                    }
                }
                DefKind::Fn(info) if info.linkage.is_ffi() => {
                    for p in &info.params {
                        if p.ty.is_error() {
                            continue;
                        }
                        let mut seen = std::collections::HashSet::new();
                        if let Some(reason) = self.ffi_type_error(&p.ty, &mut seen) {
                            self.err(
                                "E1004",
                                format!(
                                    "parameter `{}` of FFI function `{}` has type `{}`, which is not allowed across an FFI boundary: {}",
                                    p.name,
                                    info.name,
                                    ty_to_string(&p.ty, &self.defs),
                                    reason
                                ),
                                p.span,
                            );
                        }
                    }
                    let ret_ok = matches!(info.ret.strip_refined(), Ty::Unit | Ty::Error);
                    if !ret_ok {
                        let mut seen = std::collections::HashSet::new();
                        if let Some(reason) = self.ffi_type_error(&info.ret, &mut seen) {
                            self.err(
                                "E1004",
                                format!(
                                    "return type `{}` of FFI function `{}` is not allowed across an FFI boundary: {}",
                                    ty_to_string(&info.ret, &self.defs),
                                    info.name,
                                    reason
                                ),
                                info.signature_span,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Return a reason string when `ty` is not permitted across an
    /// `extern`/`export` C ABI boundary. `seen` breaks recursive extern-struct
    /// traversal (cycles are separately rejected by layout/IR).
    fn ffi_type_error(
        &self,
        ty: &Ty,
        seen: &mut std::collections::HashSet<DefId>,
    ) -> Option<String> {
        match ty.strip_refined() {
            Ty::Bool
            | Ty::Int(_)
            | Ty::Float(_)
            | Ty::CPtr
            | Ty::Error => None,
            Ty::Ref { inner, .. } => match self.ffi_type_error(inner, seen) {
                None => None,
                Some(r) => Some(format!("reference target is not FFI-compatible: {}", r)),
            },
            Ty::Slice { inner, .. } => match self.ffi_type_error(inner, seen) {
                None => None,
                Some(r) => Some(format!("slice element is not FFI-compatible: {}", r)),
            },
            Ty::Array { elem, len } => {
                let n = len.eval();
                if n.is_none() {
                    return Some("array length is not a compile-time constant".to_string());
                }
                if n.unwrap_or(0) <= 0 {
                    return Some("fixed array length must be positive".to_string());
                }
                match self.ffi_type_error(elem, seen) {
                    None => None,
                    Some(r) => Some(format!("array element is not FFI-compatible: {}", r)),
                }
            }
            Ty::Struct { def, args } => {
                if !args.is_empty() {
                    return Some("generic struct instantiations are not C-ABI stable".to_string());
                }
                let info = match self.defs.get(def.0 as usize).map(|d| &d.kind) {
                    Some(DefKind::Struct(i)) => i,
                    _ => return Some("unresolved struct type".to_string()),
                };
                if !info.is_extern {
                    return Some(format!(
                        "packed struct `{}` is not C-ABI compatible; declare it as `extern struct`",
                        info.name
                    ));
                }
                if !seen.insert(*def) {
                    return Some("recursive extern struct".to_string());
                }
                let mut result = None;
                for f in &info.fields {
                    if let Some(r) = self.ffi_type_error(&f.ty, seen) {
                        result = Some(format!(
                            "field `{}` of extern struct `{}` is not FFI-compatible: {}",
                            f.name, info.name, r
                        ));
                        break;
                    }
                }
                seen.remove(def);
                result
            }
            Ty::Enum { .. } => Some("Levy enums are not C-ABI types in v1".to_string()),
            Ty::Tuple(_) => Some("tuples are not C-ABI types".to_string()),
            Ty::Optional(_) => Some("optionals are not C-ABI types".to_string()),
            Ty::ErrorUnion(..) => Some("error unions are not C-ABI types".to_string()),
            Ty::ArraySeq { .. } => {
                Some("dynamic/bounded arrays are not fixed C-ABI types".to_string())
            }
            Ty::Unit | Ty::Never => Some("unit/never is only allowed as a return type (`void`)".to_string()),
            other => Some(format!("`{}` is not a C-ABI type", ty_to_string(other, &self.defs))),
        }
    }

    fn resolve_global(&mut self, module: usize, node: NodeId) -> Option<DefKind> {
        let decl = match self.loaded.modules[module].ast.kind(node) {
            NodeKind::Global(g) => g.clone(),
            _ => return None,
        };
        let ty = decl.ty.map(|t| self.resolve_type(module, t));
        Some(DefKind::Global(GlobalInfo {
            name: decl.name.text.clone(),
            ty,
            init: decl.init,
            kind: decl.kind,
            is_pub: decl.is_pub,
            span: decl.span,
        }))
    }

    // ------------------------------------------------------------------
    // Type resolution
    // ------------------------------------------------------------------

    fn resolve_type(&mut self, module: usize, node: NodeId) -> Ty {
        let tnode = match self.loaded.modules[module].ast.ty(node).cloned() {
            Some(t) => t,
            None => return Ty::Error,
        };
        let span = self.loaded.modules[module].ast.span(node);
        let ty = match tnode {
            TypeNode::Error => Ty::Error,
            TypeNode::Prim(p) => match p {
                PrimTy::Bool => Ty::Bool,
                PrimTy::I8 => Ty::Int(IntTy::I8),
                PrimTy::I16 => Ty::Int(IntTy::I16),
                PrimTy::I32 => Ty::Int(IntTy::I32),
                PrimTy::I64 => Ty::Int(IntTy::I64),
                PrimTy::Isize => Ty::Int(IntTy::Isize),
                PrimTy::U8 => Ty::Int(IntTy::U8),
                PrimTy::U16 => Ty::Int(IntTy::U16),
                PrimTy::U32 => Ty::Int(IntTy::U32),
                PrimTy::U64 => Ty::Int(IntTy::U64),
                PrimTy::Usize => Ty::Int(IntTy::Usize),
                PrimTy::F32 => Ty::Float(FloatTy::F32),
                PrimTy::F64 => Ty::Float(FloatTy::F64),
                PrimTy::CPtr => Ty::CPtr,
                PrimTy::Never => Ty::Never,
            },
            TypeNode::Path { qual, args, var_mode } => {
                self.resolve_type_path(module, &qual, &args, var_mode, span, Some(node))
            }
            TypeNode::Ref { is_const, inner } => {
                let t = self.resolve_type(module, inner);
                Ty::Ref { is_const, inner: Box::new(t) }
            }
            TypeNode::Slice { is_const, inner } => {
                let t = self.resolve_type(module, inner);
                Ty::Slice { is_const, inner: Box::new(t) }
            }
            TypeNode::ArrayFixed { elem, len } => {
                let t = self.resolve_type(module, elem);
                let evaluated = self.eval_const_val(module, len);
                if let Some(v) = &evaluated {
                    self.record_fragment_result(module, "array-length", self.loaded.modules[module].ast.span(len), v);
                }
                let val = evaluated.unwrap_or_else(|| {
                    let sp = self.loaded.modules[module].ast.span(len);
                    self.err(
                        "E0804",
                        "array length is not a compile-time constant from the decidable fragment",
                        sp,
                    );
                    ConstVal::Lit(0)
                });
                if let Some(n) = val.eval() {
                    if n < 0 {
                        self.err("E0804", "array length cannot be negative", self.loaded.modules[module].ast.span(len));
                        Ty::Error
                    } else {
                        Ty::Array { elem: Box::new(t), len: ConstVal::Lit(n) }
                    }
                } else {
                    Ty::Array { elem: Box::new(t), len: val }
                }
            }
            TypeNode::ArraySeq { elem, kind } => {
                let t = self.resolve_type(module, elem);
                let k = match kind {
                    SeqKind::Frozen => SeqKindTy::Frozen,
                    SeqKind::Grow => SeqKindTy::Grow,
                    SeqKind::GrowShrink => SeqKindTy::GrowShrink,
                    SeqKind::Bounded(None) => SeqKindTy::Bounded(None),
                    SeqKind::Bounded(Some(n)) => {
                        let evaluated = self.eval_const_val(module, n);
                        if let Some(v) = &evaluated {
                            self.record_fragment_result(module, "array-bound", self.loaded.modules[module].ast.span(n), v);
                        }
                        let val = evaluated.unwrap_or_else(|| {
                            let sp = self.loaded.modules[module].ast.span(n);
                            self.err(
                                "E0804",
                                "array bound is not a compile-time constant from the decidable fragment",
                                sp,
                            );
                            ConstVal::Lit(0)
                        });
                        if let Some(v) = val.eval() {
                            if v < 0 {
                                self.err("E0804", "array bound cannot be negative", self.loaded.modules[module].ast.span(n));
                            }
                            SeqKindTy::Bounded(Some(ConstVal::Lit(v.max(0))))
                        } else {
                            SeqKindTy::Bounded(Some(val))
                        }
                    }
                };
                Ty::ArraySeq { elem: Box::new(t), kind: k }
            }
            TypeNode::Optional { inner } => {
                Ty::Optional(Box::new(self.resolve_type(module, inner)))
            }
            TypeNode::ErrorUnion { ok, err } => Ty::ErrorUnion(
                Box::new(self.resolve_type(module, ok)),
                Box::new(self.resolve_type(module, err)),
            ),
            TypeNode::Tuple { elems } => {
                if elems.is_empty() {
                    Ty::Unit
                } else {
                    let ts = elems.iter().map(|&e| self.resolve_type(module, e)).collect();
                    Ty::Tuple(ts)
                }
            }
            TypeNode::Fn { params, ret } => {
                let ps = params.iter().map(|&p| self.resolve_type(module, p)).collect();
                let r = ret.map(|r| self.resolve_type(module, r)).unwrap_or(Ty::Unit);
                if !self.allow_fn_type {
                    self.err(
                        "E0601",
                        "function type cannot be stored or used outside a generic parameter bound",
                        span,
                    );
                    Ty::Error
                } else {
                    Ty::Fn { params: ps, ret: Box::new(r) }
                }
            }
            TypeNode::Refinement { name, ty, pred, pred_span } => {
                let base = self.resolve_type(module, ty);
                let bound = self.new_local(
                    module,
                    None,
                    name.text.clone(),
                    base.clone(),
                    false,
                    true,
                    name.span,
                );
                let rid = self.refinements.len() as u32;
                let pred_span = pred_span;
                self.refinements.push(RefinementInfo {
                    base: base.clone(),
                    pred,
                    module,
                    bound_local: bound,
                    var_name: name.text.clone(),
                    var_span: name.span,
                    span: pred_span,
                    pred_span,
                    extra_locals: self.type_locals.clone(),
                    generic_scope: self.generic_scope.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                });
                Ty::Refined(Box::new(base), rid)
            }
            TypeNode::Handle { inner } => {
                Ty::Handle(Box::new(self.resolve_type(module, inner)))
            }
        };
        self.set_ty(module, node, ty.clone());
        ty
    }

    // Recheck symbolic lengths after substitution. A valid template can
    // specialize to a negative length or to division by zero.
    fn validate_instantiated_lengths(&mut self, ty: &Ty, span: Span) {
        match ty.strip_refined() {
            Ty::Array { elem, len } | Ty::ArraySeq { elem, kind: SeqKindTy::Bounded(Some(len)) } => {
                if !len.has_param() && len.eval().and_then(|n| usize::try_from(n).ok()).is_none() {
                    self.err("E0804", "array length must be a non-negative compile-time integer fitting `usize`", span);
                }
                self.validate_instantiated_lengths(elem, span);
            }
            Ty::Ref { inner, .. } | Ty::Slice { inner, .. } | Ty::Optional(inner)
            | Ty::ArraySeq { elem: inner, .. } => self.validate_instantiated_lengths(inner, span),
            Ty::Tuple(ts) => {
                for t in ts { self.validate_instantiated_lengths(t, span); }
            }
            Ty::ErrorUnion(ok, err) => {
                self.validate_instantiated_lengths(ok, span);
                self.validate_instantiated_lengths(err, span);
            }
            _ => {}
        }
    }

    pub(crate) fn subst_ty_inst(
        &mut self,
        ty: &Ty,
        owner: DefId,
        args: &[GenericArg],
    ) -> Ty {
        match ty {
            Ty::TypeParam { owner: o, index, name: _ } => {
                if *o == owner {
                    if let Some(GenericArg::Type(t)) = args.get(*index as usize) {
                        return t.clone();
                    }
                }
                ty.clone()
            }
            Ty::Refined(base, rid) => {
                let nb = self.subst_ty_inst(base, owner, args);
                let nrid = self.instantiate_refinement(*rid, nb.clone(), owner, args);
                Ty::Refined(Box::new(nb), nrid)
            }
            Ty::Ref { is_const, inner } => Ty::Ref {
                is_const: *is_const,
                inner: Box::new(self.subst_ty_inst(inner, owner, args)),
            },
            Ty::Slice { is_const, inner } => Ty::Slice {
                is_const: *is_const,
                inner: Box::new(self.subst_ty_inst(inner, owner, args)),
            },
            Ty::Array { elem, len } => Ty::Array {
                elem: Box::new(self.subst_ty_inst(elem, owner, args)),
                len: len.subst(owner, args),
            },
            Ty::ArraySeq { elem, kind } => Ty::ArraySeq {
                elem: Box::new(self.subst_ty_inst(elem, owner, args)),
                kind: match kind {
                    SeqKindTy::Bounded(Some(n)) => SeqKindTy::Bounded(Some(n.subst(owner, args))),
                    other => other.clone(),
                },
            },
            Ty::Optional(inner) => Ty::Optional(Box::new(self.subst_ty_inst(inner, owner, args))),
            Ty::ErrorUnion(ok, err) => Ty::ErrorUnion(
                Box::new(self.subst_ty_inst(ok, owner, args)),
                Box::new(self.subst_ty_inst(err, owner, args)),
            ),
            Ty::Tuple(ts) => Ty::Tuple(
                ts.iter().map(|t| self.subst_ty_inst(t, owner, args)).collect(),
            ),
            Ty::Struct { def, args: gargs } => Ty::Struct {
                def: *def,
                args: gargs
                    .iter()
                    .map(|a| subst_generic_arg_inst(self, a, owner, args))
                    .collect(),
            },
            Ty::Enum { def, var_mode, args: gargs } => Ty::Enum {
                def: *def,
                var_mode: *var_mode,
                args: gargs
                    .iter()
                    .map(|a| subst_generic_arg_inst(self, a, owner, args))
                    .collect(),
            },
            Ty::Handle(inner) => Ty::Handle(Box::new(self.subst_ty_inst(inner, owner, args))),
            Ty::Pool(inner) => Ty::Pool(Box::new(self.subst_ty_inst(inner, owner, args))),
            Ty::Queue(inner) => Ty::Queue(Box::new(self.subst_ty_inst(inner, owner, args))),
            Ty::Fn { params, ret } => Ty::Fn {
                params: params
                    .iter()
                    .map(|t| self.subst_ty_inst(t, owner, args))
                    .collect(),
                ret: Box::new(self.subst_ty_inst(ret, owner, args)),
            },
            other => other.clone(),
        }
    }

    fn instantiate_refinement(
        &mut self,
        rid: u32,
        new_base: Ty,
        owner: DefId,
        args: &[GenericArg],
    ) -> u32 {
        let Some(info) = self.refinements.get(rid as usize).cloned() else {
            return rid;
        };
        let mut changed = false;
        for (_, binding) in &info.generic_scope {
            match binding {
                GenericBinding::ConcreteConst(cv, _) if cv.has_param() => changed = true,
                GenericBinding::Const { owner: o, index, .. }
                | GenericBinding::Type { owner: o, index, .. }
                    if *o == owner && (*index as usize) < args.len() =>
                {
                    changed = true;
                }
                _ => {}
            }
        }
        if !changed {
            return rid;
        }
        let key = format!("{}:{}:{:?}", rid, owner.0, args);
        if let Some(&existing) = self.refinement_inst_cache.get(&key) {
            return existing;
        }
        let mut new_scope = Vec::new();
        for (name, binding) in &info.generic_scope {
            let nb = match binding {
                GenericBinding::ConcreteConst(cv, ty) => GenericBinding::ConcreteConst(cv.subst(owner, args), *ty),
                GenericBinding::Const { owner: o, index, ty, .. } if *o == owner => {
                    match args.get(*index as usize) {
                        Some(GenericArg::Const(cv)) => {
                            GenericBinding::ConcreteConst(cv.clone(), *ty)
                        }
                        Some(GenericArg::Type(t)) => GenericBinding::ConcreteType(t.clone()),
                        None => binding.clone(),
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
        let mut node_map = HashMap::new();
        let new_pred = self.clone_ast_node(info.module, info.pred, &mut node_map);
        self.grow_node_tables(info.module);
        let bound = self.new_local(
            info.module,
            None,
            info.var_name.clone(),
            new_base.clone(),
            false,
            true,
            info.var_span,
        );
        let nrid = self.refinements.len() as u32;
        self.refinements.push(RefinementInfo {
            base: new_base,
            pred: new_pred,
            module: info.module,
            bound_local: bound,
            var_name: info.var_name.clone(),
            var_span: info.var_span,
            span: info.span,
            pred_span: info.pred_span,
            extra_locals: info.extra_locals.clone(),
            generic_scope: new_scope,
        });
        self.refinement_inst_cache.insert(key, nrid);
        nrid
    }

    pub(crate) fn fields_with_args_inst(
        &mut self,
        fields: &[FieldInfo],
        owner: DefId,
        args: &[GenericArg],
    ) -> Vec<FieldInfo> {
        let out: Vec<FieldInfo> = fields
            .iter()
            .map(|f| {
                let mut nf = f.clone();
                nf.ty = self.subst_ty_inst(&f.ty, owner, args);
                self.validate_instantiated_lengths(&nf.ty, f.span);
                nf
            })
            .collect();
        let key = agg_inst_key(owner, args);
        self.struct_instantiations.entry(key).or_insert_with(|| out.clone());
        out
    }

    pub(crate) fn variants_with_args_inst(
        &mut self,
        variants: &[VariantInfo],
        owner: DefId,
        args: &[GenericArg],
    ) -> Vec<VariantInfo> {
        let mut out = Vec::new();
        for v in variants {
            let kind = match &v.kind {
                VariantKindInfo::Unit => VariantKindInfo::Unit,
                VariantKindInfo::Tuple(ts) => VariantKindInfo::Tuple(
                    ts.iter().map(|t| self.subst_ty_inst(t, owner, args)).collect(),
                ),
                VariantKindInfo::Struct(fs) => VariantKindInfo::Struct(
                    fs.iter()
                        .map(|f| {
                            let mut nf = f.clone();
                            nf.ty = self.subst_ty_inst(&f.ty, owner, args);
                            self.validate_instantiated_lengths(&nf.ty, f.span);
                            nf
                        })
                        .collect(),
                ),
            };
            out.push(VariantInfo { name: v.name.clone(), kind, span: v.span });
        }
        let key = agg_inst_key(owner, args);
        self.enum_instantiations.entry(key).or_insert_with(|| out.clone());
        out
    }

    fn resolve_type_path(
        &mut self,
        module: usize,
        qual: &[Name],
        args: &[NodeId],
        var_mode: bool,
        span: Span,
        node: Option<NodeId>,
    ) -> Ty {
        let last = qual.last().map(|n| n.text.as_str()).unwrap_or("");
        if qual.len() == 1 {
            if let Some(binding) = self.generic_scope.get(last).cloned() {
                return match binding {
                    GenericBinding::Type { owner, index, name } => {
                        Ty::TypeParam { owner, index, name }
                    }
                    GenericBinding::ConcreteType(t) => return t,
                    GenericBinding::ConcreteConst(v, _) => {
                        self.err(
                            "E1004",
                            format!("`{}` is a const generic argument, not a type", v),
                            span,
                        );
                        Ty::Error
                    }
                    GenericBinding::Const { name, .. } => {
                        self.err(
                            "E1004",
                            format!("`{}` is a const generic parameter, not a type", name),
                            span,
                        );
                        Ty::Error
                    }
                };
            }
        }
        if let Some(builtin) = match last {
            "Pool" => Some("Pool"),
            "Queue" => Some("Queue"),
            "Sender" => Some("Sender"),
            "Receiver" => Some("Receiver"),
            "Thread" => Some("Thread"),
            _ => None,
        } {
            if qual.len() == 1 {
                if builtin == "Thread" {
                    if !args.is_empty() {
                        self.err("E1004", "`Thread` does not take type arguments", span);
                    }
                    let ty = Ty::Thread;
                    if let Some(n) = node { self.set_ty(module, n, ty.clone()); }
                    return ty;
                }
                if !args.is_empty() {
                    if args.len() != 1 {
                        self.err(
                            "E1006",
                            format!("`{}` expects 1 type argument, found {}", builtin, args.len()),
                            span,
                        );
                    }
                    let inner = self.resolve_type_arg_type(module, args[0]);
                    let qty = match builtin {
                        "Pool" => {
                            let ty = Ty::Pool(Box::new(inner));
                            self.pool_type_checks.push((ty.clone(), span));
                            ty
                        }
                        "Queue" => Ty::Queue(Box::new(inner)),
                        "Sender" => Ty::Sender(Box::new(inner)),
                        "Receiver" => Ty::Receiver(Box::new(inner)),
                        _ => Ty::Error,
                    };
                    if let Some(n) = node { self.set_ty(module, n, qty.clone()); }
                    return qty;
                } else if builtin == "Pool" || builtin == "Queue" || builtin == "Sender" || builtin == "Receiver" {
                    self.err(
                        "E1004",
                        format!("`{}` requires a type argument", builtin),
                        span,
                    );
                    return Ty::Error;
                }
            }
        }
        let def_id = match self.resolve_type_name(module, qual, span) {
            Some(id) => id,
            None => return Ty::Error,
        };
        if matches!(
            self.loaded.modules[self.defs[def_id.0 as usize].module]
                .ast
                .kind(self.defs[def_id.0 as usize].node),
            NodeKind::Struct(_) | NodeKind::Enum(_)
        ) {
            self.ensure_def_resolved(def_id);
        }
        if let Some(n) = node {
            self.set_res(module, n, Resolution::Def(def_id));
        }
        let generics = self.defs[def_id.0 as usize].generics.clone();
        if args.is_empty() && generics.is_empty() {
            let kind_is_alias = matches!(self.defs[def_id.0 as usize].kind, DefKind::Alias(_));
            if kind_is_alias {
                return self.resolve_alias_def(def_id);
            }
            return match self.loaded.modules[self.defs[def_id.0 as usize].module]
                .ast
                .kind(self.defs[def_id.0 as usize].node)
            {
                NodeKind::Struct(_) => Ty::Struct { def: def_id, args: Vec::new() },
                NodeKind::Enum(_) => Ty::Enum { def: def_id, var_mode, args: Vec::new() },
                NodeKind::TypeAlias(_) => self.resolve_alias_def(def_id),
                _ => {
                    self.err("E1004", format!("`{}` is not a type", last), span);
                    Ty::Error
                }
            };
        }
        if generics.is_empty() && !args.is_empty() {
            self.err(
                "E1006",
                format!("type `{}` does not take generic arguments", last),
                span,
            );
            return Ty::Error;
        }
        if args.len() != generics.len() {
            self.err(
                "E1006",
                format!(
                    "type `{}` expects {} generic argument(s), found {}",
                    last,
                    generics.len(),
                    args.len()
                ),
                span,
            );
            return Ty::Error;
        }
        let resolved_args = self.resolve_generic_args(module, &generics, args, span);
        let kind_is_alias = matches!(self.defs[def_id.0 as usize].kind, DefKind::Alias(_));
        if kind_is_alias {
            let template = self.resolve_alias_def(def_id);
            let ty = self.subst_ty_inst(&template, def_id, &resolved_args);
            self.validate_instantiated_lengths(&ty, span);
            return ty;
        }
        match self.loaded.modules[self.defs[def_id.0 as usize].module]
            .ast
            .kind(self.defs[def_id.0 as usize].node)
        {
            NodeKind::Struct(_) => Ty::Struct { def: def_id, args: resolved_args },
            NodeKind::Enum(_) => Ty::Enum { def: def_id, var_mode, args: resolved_args },
            NodeKind::TypeAlias(_) => {
                let template = self.resolve_alias_def(def_id);
                self.subst_ty_inst(&template, def_id, &resolved_args)
            }
            _ => {
                self.err(
                    "E1004",
                    format!("`{}` is not a type", last),
                    span,
                );
                Ty::Error
            }
        }
    }

    fn resolve_generic_args(
        &mut self,
        module: usize,
        generics: &[GenericParamInfo],
        args: &[NodeId],
        span: Span,
    ) -> Vec<GenericArg> {
        let mut out = Vec::new();
        for (i, node) in args.iter().enumerate() {
            let expected = generics.get(i).map(|g| &g.kind);
            let arg_node = self.loaded.modules[module].ast.kind(*node).clone();
            match arg_node {
                NodeKind::TypeArg(TypeArgKind::Type(t)) => {
                    match expected {
                        Some(GenericParamKindInfo::Type { .. }) | None => {
                            out.push(GenericArg::Type(self.resolve_type(module, t)));
                        }
                        Some(GenericParamKindInfo::Const { .. }) => {
                            self.err(
                                "E1006",
                                "expected a const generic argument (`const <expr>`)",
                                self.loaded.modules[module].ast.span(*node),
                            );
                            out.push(GenericArg::Type(Ty::Error));
                        }
                    }
                }
                NodeKind::TypeArg(TypeArgKind::Const(e)) => {
                    match expected {
                        Some(GenericParamKindInfo::Const { .. }) | None => {
                            let expected_ty = match expected {
                                Some(GenericParamKindInfo::Const { ty }) => Some(ty.clone()),
                                _ => None,
                            };
                            let mut evaluated_ty = None;
                            let mut val = None;
                            if let Some(et) = &expected_ty {
                                if let Some((cv, ty)) = self.eval_const_val_expected(module, e, et) {
                                    evaluated_ty = Some(ty);
                                    val = Some(cv);
                                }
                            }
                            if val.is_none() {
                                val = self.eval_const_val(module, e);
                            }
                            let v = match val {
                                Some(v) => match v.eval() {
                                    Some(n) => {
                                        if n < 0 && !expected_ty.as_ref().and_then(Ty::as_int).is_some_and(|i| i.is_signed()) {
                                            let sp = self.loaded.modules[module].ast.span(e);
                                            self.err(
                                                "E0804",
                                                "const generic argument cannot be negative",
                                                sp,
                                            );
                                        } else if let Some(GenericParamKindInfo::Const { ty }) = expected {
                                            if let Some(decl) = ty.strip_refined().as_int() {
                                                if !decl.fits(n) {
                                                    let sp = self.loaded.modules[module].ast.span(e);
                                                    self.err(
                                                        "E0804",
                                                        format!(
                                                            "const generic argument does not fit in `{}`",
                                                            decl.name()
                                                        ),
                                                        sp,
                                                    );
                                                }
                                            }
                                        }
                                        let _ = &evaluated_ty;
                                        ConstVal::Lit(n)
                                    }
                                    None if v.has_param() => v,
                                    None => {
                                        let sp = self.loaded.modules[module].ast.span(e);
                                        self.err(
                                            "E0804",
                                            "const generic argument is not a compile-time constant from the decidable fragment",
                                            sp,
                                        );
                                        ConstVal::Lit(0)
                                    }
                                },
                                None => {
                                    let sp = self.loaded.modules[module].ast.span(e);
                                    self.err(
                                        "E0804",
                                        "const generic argument is not a compile-time constant from the decidable fragment",
                                        sp,
                                    );
                                    ConstVal::Lit(0)
                                }
                            };
                            if matches!(v, ConstVal::Lit(_)) {
                                self.record_fragment_result(
                                    module,
                                    "const-argument",
                                    self.loaded.modules[module].ast.span(e),
                                    &v,
                                );
                            }
                            out.push(GenericArg::Const(v));
                        }
                        Some(GenericParamKindInfo::Type { .. }) => {
                            self.err(
                                "E1006",
                                "expected a type generic argument",
                                self.loaded.modules[module].ast.span(*node),
                            );
                            out.push(GenericArg::Const(ConstVal::Lit(0)));
                        }
                    }
                }
                _ => {
                    let _ = span;
                    out.push(GenericArg::Type(Ty::Error));
                }
            }
        }
        out
    }

    fn resolve_type_arg_type(&mut self, module: usize, arg: NodeId) -> Ty {
        match self.loaded.modules[module].ast.kind(arg).clone() {
            NodeKind::TypeArg(TypeArgKind::Type(t)) => self.resolve_type(module, t),
            NodeKind::TypeArg(TypeArgKind::Const(e)) => {
                let sp = self.loaded.modules[module].ast.span(e);
                self.err("E1006", "expected a type argument, found a const argument", sp);
                Ty::Error
            }
            NodeKind::Type(t) => {
                // Defensive: TypeArg wrapper absent.
                self.resolve_type(module, node_of_type(module, &self.loaded, arg, t))
            }
            _ => Ty::Error,
        }
    }

    fn resolve_type_name(&mut self, module: usize, qual: &[Name], span: Span) -> Option<DefId> {
        let joined = qual.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("::");
        let def = self.lookup_path_item(module, qual, span);
        match def {
            Some(ScopeItem::Def(id)) => {
                let d = &self.defs[id.0 as usize];
                let is_type = matches!(
                    self.loaded.modules[d.module].ast.kind(d.node),
                    NodeKind::Struct(_) | NodeKind::Enum(_) | NodeKind::TypeAlias(_)
                );
                if is_type {
                    Some(id)
                } else {
                    self.err("E1004", format!("`{}` is not a type", joined), span);
                    None
                }
            }
            Some(ScopeItem::Builtin(_)) => {
                self.err("E1004", format!("`{}` is not a type", joined), span);
                None
            }
            None => None,
        }
    }

    fn follow_exports<'a>(&self, mut target: usize, path: &'a [Name]) -> Result<usize, ModulePathError<'a>> {
        for segment in path {
            let scope = &self.module_scopes[target];
            target = scope.public_module(&segment.text).ok_or_else(|| ModulePathError {
                segment,
                private: scope.modules.contains_key(&segment.text),
            })?;
        }
        Ok(target)
    }

    fn report_module_error(&mut self, error: ModulePathError<'_>) {
        let name = &error.segment.text;
        if error.private {
            self.err("E1003", format!("module import `{name}` is private"), error.segment.span);
        } else {
            self.err("E1001", format!("no exported module `{name}`"), error.segment.span);
        }
    }

    // The first module must be bound here. Only public bindings can extend it.
    fn path_module<'a>(&self, module: usize, path: &'a [Name]) -> Option<Result<usize, ModulePathError<'a>>> {
        let scope = &self.module_scopes[module];
        let (first, rest) = path.split_first()?;
        if !rest.is_empty() {
            if let Some((prefix, target)) = scope.direct_paths.iter()
                .filter(|(prefix, _)| prefix.len() <= path.len()
                    && prefix.iter().zip(path).all(|(a, b)| a.text == b.text))
                .max_by_key(|(prefix, _)| prefix.len()) {
                return Some(self.follow_exports(*target, &path[prefix.len()..]));
            }
        }
        let target = *scope.modules.get(&first.text)?;
        Some(self.follow_exports(target, rest))
    }

    // Non-diagnostic lookup for enum constructors and type-level expressions.
    fn visible_def(&self, module: usize, qual: &[Name]) -> Option<DefId> {
        let (item, path) = qual.split_last()?;
        if path.is_empty() { return self.module_scope_simple(module, &item.text); }
        let target = self.path_module(module, path)?.ok()?;
        let scope = &self.module_scopes[target];
        if let Some(ScopeItem::Def(id)) = scope.public_item(&item.text) { return Some(id); }
        let id = *scope.own.get(&item.text)?;
        let def = &self.defs[id.0 as usize];
        (def.module == module || def.is_pub).then_some(id)
    }

    fn lookup_path_item(
        &mut self,
        module: usize,
        qual: &[Name],
        span: Span,
    ) -> Option<ScopeItem> {
        if qual.is_empty() {
            return None;
        }
        let joined = qual.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("::");
        if qual.len() == 1 {
            let name = &qual[0].text;
            if let Some(&id) = self.module_scopes[module].own.get(name) {
                return Some(ScopeItem::Def(id));
            }
            if let Some(&sc) = self.module_scopes[module].imported_items.get(name) {
                return Some(sc);
            }
            self.err("E1001", format!("unknown name `{}`", name), span);
            return None;
        }
        let target = match self.path_module(module, &qual[..qual.len() - 1]) {
            Some(Ok(target)) => target,
            Some(Err(error)) => {
                self.report_module_error(error);
                return None;
            }
            None => {
                self.err("E1001", format!("unknown module or path `{}`", joined), span);
                return None;
            }
        };
        let item = qual.last().unwrap();
        self.lookup_module_item(module, target, &item.text, span)
    }

    fn builtin_value(&self, name: &str) -> Option<BuiltinKind> {
        match name {
            "str" => Some(BuiltinKind::Str),
            "format" => Some(BuiltinKind::Format),
            "abort" => Some(BuiltinKind::Abort),
            "exit" => Some(BuiltinKind::Exit),
            "Some" => Some(BuiltinKind::Some),
            "Ok" => Some(BuiltinKind::Ok),
            "Err" => Some(BuiltinKind::Err),
            "__levy_io_print" => Some(BuiltinKind::Print),
            "__levy_io_println" => Some(BuiltinKind::Println),
            "__levy_io_eprintln" => Some(BuiltinKind::Eprintln),
            "__levy_io_read_file" => Some(BuiltinKind::IoReadFile),
            "__levy_io_write_file" => Some(BuiltinKind::IoWriteFile),
            "__levy_io_append_file" => Some(BuiltinKind::IoAppendFile),
            "__levy_io_read_line" => Some(BuiltinKind::IoReadLine),
            "__levy_str_parse_f64" => Some(BuiltinKind::StrParseF64),
            "__levy_thread_hardware_threads" => Some(BuiltinKind::ThreadHardwareThreads),
            "__levy_thread_sleep_ms" => Some(BuiltinKind::ThreadSleepMs),
            _ => None,
        }
    }

    pub(crate) fn eval_const_val(&mut self, module: usize, node: NodeId) -> Option<ConstVal> {
        self.eval_const_val_m12(module, node)
    }

    // ------------------------------------------------------------------
    // Diagnostics helpers
    // ------------------------------------------------------------------

    fn type_mismatch(&mut self, span: Span, expected: &Ty, found: &Ty) {
        if expected.is_error() || found.is_error() {
            return;
        }
        let e = self.ty_string(expected);
        let f = self.ty_string(found);
        self.err(
            "E1004",
            format!("type mismatch: expected `{}`, found `{}`", e, f),
            span,
        );
    }

    fn can_coerce(&self, from: &Ty, to: &Ty) -> bool {
        if from.is_error() || to.is_error() {
            return true;
        }
        let from = from.strip_refined();
        let to = to.strip_refined();
        if from == to {
            return true;
        }
        if matches!(from, Ty::Never) {
            return true;
        }
        if matches!(from, Ty::IntLit) && matches!(to, Ty::Int(_)) {
            return true;
        }
        match (from, to) {
            (Ty::Ref { is_const: fc, inner: fi }, Ty::Ref { is_const: tc, inner: ti }) => {
                (!fc || *tc) && self.can_coerce(fi, ti)
            }
            (Ty::Slice { is_const: fc, inner: fi }, Ty::Slice { is_const: tc, inner: ti }) => {
                (!fc || *tc) && fi == ti
            }
            (Ty::Array { elem, .. }, Ty::Slice { inner, .. }) => elem == inner,
            (Ty::ArraySeq { elem, .. }, Ty::Slice { inner, .. }) => elem == inner,
            (
                Ty::Ref { is_const: rc, inner },
                Ty::Slice { is_const: sc, inner: ti },
            ) => {
                let elem = match inner.strip_refined() {
                    Ty::Array { elem, .. } | Ty::ArraySeq { elem, .. } => elem,
                    _ => return false,
                };
                (!*rc || *sc) && elem == ti
            }
            (Ty::Optional(inner), Ty::Optional(ti)) => self.can_coerce(inner, ti),
            (_, Ty::Optional(ti)) => self.can_coerce(from, ti),
            (Ty::ErrorUnion(a1, e1), Ty::ErrorUnion(a2, e2)) => {
                self.can_coerce(a1, a2) && e1 == e2
            }
            (_, Ty::ErrorUnion(ok, err)) => {
                ok != err && self.can_coerce(from, ok)
            }
            (Ty::Enum { def: a, .. }, Ty::Enum { def: b, .. }) => a == b,
            (Ty::Tuple(a), Ty::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| self.can_coerce(x, y))
            }
            _ => false,
        }
    }

    // ------------------------------------------------------------------
    // Literal helpers
    // ------------------------------------------------------------------

    fn lit_value(&self, module: usize, node: NodeId) -> Option<i128> {
        let ast = &self.loaded.modules[module].ast;
        match ast.kind(node) {
            NodeKind::Expr(ExprKind::IntLit { value, .. }) => Some(*value as i128),
            NodeKind::Expr(ExprKind::CharLit(v)) => Some(*v as i128),
            NodeKind::Expr(ExprKind::Unary { op: UnaryOp::Neg, expr }) => {
                let inner = self.lit_value(module, *expr)?;
                Some(-inner)
            }
            _ => None,
        }
    }

    fn adapt_literal(&mut self, module: usize, node: NodeId, target: &Ty) -> bool {
        let Some(v) = self.lit_value(module, node) else { return false };
        let target_base = target.strip_refined();
        let Ty::Int(i) = target_base else { return false };
        if !i.fits(v) {
            let sp = self.loaded.modules[module].ast.span(node);
            self.err(
                "E1004",
                format!("integer literal `{}` does not fit in type `{}`", v, i.name()),
                sp,
            );
            return true; // error already reported; avoid cascade
        }
        self.set_literal_type(module, node, target.clone());
        true
    }

    fn set_literal_type(&mut self, module: usize, node: NodeId, ty: Ty) {
        self.set_ty(module, node, ty.clone());
        if let NodeKind::Expr(ExprKind::Unary { op: UnaryOp::Neg, expr }) =
            self.loaded.modules[module].ast.kind(node)
        {
            let inner = *expr;
            self.set_ty(module, inner, ty);
        }
    }

    fn default_literal_type(&mut self, module: usize, node: NodeId) -> Option<Ty> {
        let v = self.lit_value(module, node)?;
        let ty = if v >= i64::MIN as i128 && v <= i64::MAX as i128 {
            Ty::Int(IntTy::I64)
        } else if v >= 0 && v <= u64::MAX as i128 {
            Ty::Int(IntTy::U64)
        } else {
            let sp = self.loaded.modules[module].ast.span(node);
            self.err("E1004", "integer literal does not fit in i64 or u64", sp);
            Ty::Error
        };
        self.set_literal_type(module, node, ty.clone());
        Some(ty)
    }

    fn finalize_node(&mut self, module: usize, node: NodeId, ty: &Ty) -> Ty {
        if matches!(ty, Ty::IntLit) {
            if let Some(t) = self.default_literal_type(module, node) {
                return t;
            }
            return Ty::Error;
        }
        ty.clone()
    }

    fn coerce_node(&mut self, ctx: &mut FnCtx, node: NodeId, ty: &Ty, expected: &Ty) -> bool {
        let module = ctx.module;
        if matches!(ty, Ty::IntLit) {
            if expected.strip_refined() == &Ty::Unit || expected.is_error() {
                return expected.is_error();
            }
            return self.adapt_literal(module, node, expected);
        }
        if self.can_coerce(ty, expected) {
            // Implicit promotion into optional: keep the inner type on the node
            // (the IR inserts the promotion), or update node type when safe.
            return true;
        }
        false
    }

    // ------------------------------------------------------------------
    // Shared hooks used by `crate::check_expr` module functions
    // ------------------------------------------------------------------

    pub(crate) fn expr_ty(&mut self, module: usize, node: NodeId) -> Ty {
        self.module_infos[module].node_types[node.0 as usize].clone()
    }

    pub(crate) fn set_expr_ty(&mut self, module: usize, node: NodeId, ty: Ty) {
        self.set_ty(module, node, ty);
    }

    pub(crate) fn set_expr_res(&mut self, module: usize, node: NodeId, res: Resolution) {
        self.set_res(module, node, res);
    }

    pub(crate) fn span_of(&self, module: usize, node: NodeId) -> Span {
        self.loaded.modules[module].ast.span(node)
    }

    pub(crate) fn mismatch(&mut self, span: Span, expected: &Ty, found: &Ty) {
        if expected.is_error() || found.is_error() {
            return;
        }
        let e = self.ty_string(expected);
        let f = self.ty_string(found);
        self.err(
            "E1004",
            format!("type mismatch: expected `{}`, found `{}`", e, f),
            span,
        );
    }

    pub(crate) fn err_pub(&mut self, code: &str, msg: impl Into<String>, span: Span) {
        self.err(code, msg, span);
    }

    pub(crate) fn not_impl_pub(&mut self, milestone: &str, what: &str, span: Span) {
        self.not_impl(milestone, what, span);
    }

    pub(crate) fn ty_str(&self, ty: &Ty) -> String {
        self.ty_string(ty)
    }

    pub(crate) fn local_info(&self, id: LocalId) -> &LocalInfo {
        &self.locals[id.0 as usize]
    }

    pub(crate) fn new_local_pub(
        &mut self,
        module: usize,
        fn_node: Option<NodeId>,
        name: String,
        ty: Ty,
        mutable: bool,
        is_const: bool,
        decl_span: Span,
    ) -> LocalId {
        self.new_local(module, fn_node, name, ty, mutable, is_const, decl_span)
    }

    pub(crate) fn lookup_local_ctx(&self, ctx: &FnCtx, name: &str) -> Option<LocalId> {
        ctx.lookup_local(name)
    }

    pub(crate) fn resolve_path_expr(
        &mut self,
        ctx: Option<&mut FnCtx>,
        module: usize,
        qual: &[Name],
        span: Span,
        node: Option<NodeId>,
    ) -> Resolution {
        // Local lookup when inside a function.
        if qual.len() == 1 {
            let name = &qual[0].text;
            if let Some(c) = ctx.as_ref() {
                if let Some(local) = c.lookup_local(name) {
                    if let Some(n) = node {
                        let m = c.module;
                        self.set_res(m, n, Resolution::Local(local));
                    }
                    return Resolution::Local(local);
                }
            }
        }
        let item = self.lookup_path_item(module, qual, span);
        match item {
            Some(ScopeItem::Def(id)) => {
                if let Some(n) = node {
                    self.set_res(module, n, Resolution::Def(id));
                }
                Resolution::Def(id)
            }
            Some(ScopeItem::Builtin(b)) => {
                if let Some(n) = node {
                    self.set_res(module, n, Resolution::Builtin(b));
                }
                Resolution::Builtin(b)
            }
            None => {
                if qual.len() == 1 {
                    if let Some(b) = self.builtin_value(&qual[0].text) {
                        if let Some(n) = node {
                            self.set_res(module, n, Resolution::Builtin(b));
                        }
                        return Resolution::Builtin(b);
                    }
                }
                Resolution::None
            }
        }
    }

    pub(crate) fn resolve_type_pub(&mut self, module: usize, node: NodeId) -> Ty {
        self.resolve_type(module, node)
    }

    pub(crate) fn can_coerce_pub(&self, from: &Ty, to: &Ty) -> bool {
        self.can_coerce(from, to)
    }

    pub(crate) fn coerce_pub(
        &mut self,
        ctx: &mut FnCtx,
        node: NodeId,
        ty: &Ty,
        expected: &Ty,
    ) -> bool {
        self.coerce_node(ctx, node, ty, expected)
    }

    pub(crate) fn finalize_pub(&mut self, module: usize, node: NodeId, ty: &Ty) -> Ty {
        self.finalize_node(module, node, ty)
    }

    pub(crate) fn def_clone(&self, id: DefId) -> Def {
        self.defs[id.0 as usize].clone()
    }

    /// M8 size-class check with struct/enum definitions available.
    pub(crate) fn ty_is_fixed(&self, ty: &Ty) -> bool {
        self.ty_is_fixed_rec(ty, &mut Vec::new())
    }

    fn ty_is_fixed_rec(&self, ty: &Ty, seen: &mut Vec<DefId>) -> bool {
        match ty.strip_refined() {
            Ty::Error | Ty::Never | Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::Float(_)
            | Ty::CPtr | Ty::Ref { .. } | Ty::Slice { .. } | Ty::Handle(_)
            | Ty::IntLit => true,
            Ty::Array { elem, .. } => self.ty_is_fixed_rec(elem, seen),
            Ty::ArraySeq { elem, kind } => {
                matches!(kind, crate::types::SeqKindTy::Bounded(Some(_)))
                    && self.ty_is_fixed_rec(elem, seen)
            }
            Ty::Optional(inner) => self.ty_is_fixed_rec(inner, seen),
            Ty::ErrorUnion(a, b) => {
                self.ty_is_fixed_rec(a, seen) && self.ty_is_fixed_rec(b, seen)
            }
            Ty::Tuple(ts) => ts.iter().all(|t| self.ty_is_fixed_rec(t, seen)),
            Ty::Struct { def, args } => {
                if seen.contains(def) { return true; }
                seen.push(*def);
                let r = match self.defs.get(def.0 as usize).map(|d| &d.kind) {
                    Some(DefKind::Struct(info)) => fields_with_args(&info.fields, *def, args)
                        .iter()
                        .all(|f| self.ty_is_fixed_rec(&f.ty, seen)),
                    _ => false,
                };
                seen.pop();
                r
            }
            Ty::Enum { def, args, .. } => {
                if seen.contains(def) { return true; }
                seen.push(*def);
                let r = match self.defs.get(def.0 as usize).map(|d| &d.kind) {
                    Some(DefKind::Enum(info)) => variants_with_args(&info.variants, *def, args)
                        .iter().all(|v| match &v.kind {
                        VariantKindInfo::Unit => true,
                        VariantKindInfo::Tuple(ts) => {
                            ts.iter().all(|t| self.ty_is_fixed_rec(t, seen))
                        }
                        VariantKindInfo::Struct(fs) => {
                            fs.iter().all(|f| self.ty_is_fixed_rec(&f.ty, seen))
                        }
                    }),
                    _ => false,
                };
                seen.pop();
                r
            }
            Ty::Queue(_) | Ty::Sender(_) | Ty::Receiver(_) | Ty::Thread => true,
            Ty::Pool(_) | Ty::Fn { .. } => false,
            Ty::TypeParam { .. } => true,
            Ty::Refined(_, _) => true,
        }
    }

    pub(crate) fn ty_requires_copy(&self, ty: &Ty) -> bool {
        !self.ty_is_fixed(ty)
    }

    /// Emit E0201 when a non-fixed lvalue is copied implicitly (by-value let,
    /// assignment, call argument, or struct/array literal element).
    pub(crate) fn check_implicit_copy(&mut self, module: usize, node: NodeId, dst_ty: &Ty) {
        self.check_copy_into(module, node, dst_ty, None);
    }

    fn check_copy_into(&mut self, module: usize, node: NodeId, dst_ty: &Ty, binding: Option<String>) {
        if matches!(dst_ty.strip_refined(), Ty::Ref { .. } | Ty::Slice { .. }) {
            return;
        }
        if matches!(dst_ty.strip_refined(), Ty::Sender(_) | Ty::Receiver(_)) {
            // Split queue endpoints are moved, not copied (author decision 6).
            return;
        }
        if !self.ty_requires_copy(dst_ty) {
            return;
        }
        let ast = &self.loaded.modules[module].ast;
        let ek = ast.expr(node).clone();
        // Explicit copy(...) and rvalue constructors do not copy an lvalue.
        let (name, span, src_ty, decl) = match ek {
            ExprKind::Path { ref qual, .. } if qual.len() == 1 => {
                let lid = match self.module_infos[module].resolutions[node.0 as usize] {
                    Resolution::Local(l) => l,
                    _ => return,
                };
                let info = self.local_info(lid).clone();
                (info.name, ast.span(node), info.ty, info.decl_span)
            }
            ExprKind::Field { base, ref name } => {
                let t = self.module_infos[module].node_types[node.0 as usize].clone();
                let root = match ast.expr(base) {
                    ExprKind::Path { qual, .. } if qual.len() == 1 => qual[0].text.clone(),
                    _ => name.text.clone(),
                };
                (root, ast.span(node), t, ast.span(base))
            }
            _ => return,
        };
        if !self.ty_requires_copy(&src_ty) {
            return;
        }
        let ty_s = self.ty_string(&src_ty);
        let dest = binding.unwrap_or_else(|| format!("copy_{}", name));
        let value = self.source_text_for(module, node);
        let span = if span.is_dummy() { ast.span(node) } else { span };
        let d = levy_diag::Diagnostic::error(
            "E0201",
            format!("cannot implicitly copy non-fixed value `{}` of type `{}`", name, ty_s),
            span,
        )
        .context(decl)
        .primary_label(span, "copying a non-fixed array is O(n) and must be explicit")
        .help(format!(
            "write `let {} = copy({});` to clone, or `let r = &{};` to borrow",
            dest, value, value
        ));
        self.diagnostics.push(d);
    }

    // ------------------------------------------------------------------
    // Defaults and bodies
    // ------------------------------------------------------------------

    fn check_defaults_and_bodies(&mut self) {
        // Struct and enum-variant field defaults.
        for i in 0..self.defs.len() {
            let (module, node) = (self.defs[i].module, self.defs[i].node);
            let fields = match self.defs[i].kind.clone() {
                DefKind::Struct(info) => info.fields,
                DefKind::Enum(info) => {
                    let mut fs = Vec::new();
                    for v in info.variants {
                        if let VariantKindInfo::Struct(vfs) = v.kind {
                            fs.extend(vfs);
                        }
                    }
                    fs
                }
                _ => continue,
            };
            for f in fields {
                if let Some(default_node) = f.default {
                    let mut ctx = FnCtx::new(module, node, Ty::Unit);
                    let ty = self.check_expr(&mut ctx, default_node, Some(f.ty.clone()));
                    if !self.coerce_node(&mut ctx, default_node, &ty, &f.ty) {
                        let sp = self.loaded.modules[module].ast.span(default_node);
                        self.type_mismatch(sp, &f.ty, &ty);
                    }
                }
            }
        }
        // Global initializers.
        for i in self.loaded.global_indices(&self.defs) {
            let (module, node) = (self.defs[i].module, self.defs[i].node);
            if let DefKind::Global(info) = self.defs[i].kind.clone() {
                let mut ctx = FnCtx::new(module, node, Ty::Unit);
                if let Some(init) = info.init {
                    let ty = self.check_expr(&mut ctx, init, info.ty.clone());
                    self.reject_escaping_callable(module, init, &ty, "a global");
                    if let Some(ann) = &info.ty {
                        if !self.coerce_node(&mut ctx, init, &ty, ann) {
                            let sp = self.loaded.modules[module].ast.span(init);
                            self.type_mismatch(sp, ann, &ty);
                        }
                    } else {
                        let ty2 = self.finalize_node(module, init, &ty);
                        if let DefKind::Global(g) = &mut self.defs[i].kind {
                            g.ty = Some(ty2);
                        }
                    }
                }
                if info.kind == BindingKind::Const && info.init.is_none() {
                    self.err(
                        "E1001",
                        format!("`const {}` requires an initializer", info.name),
                        info.span,
                    );
                }
            }
        }
        // Function bodies.
        for i in 0..self.defs.len() {
            let module = self.defs[i].module;
            let node = self.defs[i].node;
            let fn_info = match &self.defs[i].kind {
                DefKind::Fn(f) => f.clone(),
                _ => continue,
            };
            let def_id = DefId(i as u32);
            self.with_def_generics(def_id, |s| {
                s.check_fn_contracts(def_id, module, node, &fn_info.params, &fn_info.ret, fn_info.purity);
            });
            let Some(body) = fn_info.body else { continue };
            self.with_def_generics(def_id, |s| {
                let mut ctx = FnCtx::new(module, node, fn_info.ret.clone());
                ctx.purity = fn_info.purity;
                ctx.self_def = Some(def_id);
                ctx.spec_body = fn_info.purity == Purity::Spec;
                for p in &fn_info.params {
                    ctx.scopes[0].insert(p.name.clone(), p.local);
                }
                let body_ty = s.check_block(&mut ctx, body, Some(fn_info.ret.clone()));
                if fn_info.purity == Purity::Pure {
                    s.check_pure_fn_escapes(module, node, body, &fn_info.params);
                }
                if !matches!(fn_info.ret, Ty::Unit | Ty::Never)
                    && body_ty != Ty::Unit
                    && !s.can_coerce(&body_ty, &fn_info.ret)
                {
                    // Block tails that disagree with the return type are reported
                    // by check_block when a tail is present; this catches inference
                    // gaps without flagging return-only bodies.
                }
            });
        }
    }

    fn check_m9_rules(&mut self) {
        use std::collections::{HashMap, HashSet};
        #[derive(Default)]
        struct FnGraphInfo {
            name: String,
            is_thread: bool,
            calls: Vec<u32>,
            bails: Vec<(u32, Span)>,
            defer_calls: Vec<(u32, Span)>,
            refs: Vec<(u32, Span)>,
        }
        let mut infos = std::collections::BTreeMap::<u32, FnGraphInfo>::new();
        let mut main_def: Option<u32> = None;
        let mut fn_defs: Vec<(u32, usize, NodeId)> = Vec::new();
        for i in 0..self.defs.len() {
            if !self.defs[i].generics.is_empty() {
                continue;
            }
            if let DefKind::Fn(f) = self.defs[i].kind.clone() {
                if f.body.is_none() {
                    continue;
                }
                if f.name == "main" && self.defs[i].module == self.loaded.entry && main_def.is_none() {
                    main_def = Some(i as u32);
                }
                fn_defs.push((i as u32, self.defs[i].module, self.defs[i].node));
                infos.insert(
                    i as u32,
                    FnGraphInfo { name: f.name.clone(), is_thread: f.is_thread, ..FnGraphInfo::default() },
                );
            }
        }
        for (fid, module, _node) in &fn_defs {
            let body = match &self.defs[*fid as usize].kind {
                DefKind::Fn(f) => f.body,
                _ => None,
            };
            let Some(body) = body else { continue };
            let ast = self.loaded.modules[*module].ast.clone();
            let mut calls = Vec::new();
            let mut bails = Vec::new();
            let mut defer_calls = Vec::new();
            let mut refs = Vec::new();
            m9_walk_node(
                &ast,
                module,
                body,
                false,
                &self.module_infos[*module].resolutions,
                &self.module_infos[*module].node_mono_info,
                &mut calls,
                &mut bails,
                &mut defer_calls,
                &mut refs,
            );
            let entry = infos.get_mut(fid).unwrap();
            entry.calls.extend(calls);
            entry.bails.extend(bails);
            entry.defer_calls.extend(defer_calls);
            entry.refs.extend(refs);
        }
        let mut may_bail: HashSet<u32> = infos
            .iter()
            .filter(|(_, info)| !info.bails.is_empty())
            .map(|(id, _)| *id)
            .collect();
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
        for info in infos.values() {
            for &(callee, span) in &info.defer_calls {
                if may_bail.contains(&callee) {
                    let cname = infos
                        .get(&callee)
                        .map(|x| x.name.clone())
                        .unwrap_or_else(|| format!("fn#{}", callee));
                    let d = Diagnostic::error(
                        "E0703",
                        format!(
                            "`defer` body cannot call `{}`, which may `bail` past the defer",
                            cname
                        ),
                        span,
                    )
                    .note("defer bodies must not contain `return`, `break`, `continue`, or `bail`, nor call functions that may bail")
                    .help("move the bailing call out of the `defer` body");
                    self.diagnostics.push(d);
                }
            }
        }
        let mut edges = HashMap::<u32, std::collections::BTreeSet<u32>>::new();
        let mut indeg: HashMap<u32, u32> = infos.keys().map(|k| (*k, 0)).collect();
        for (fid, info) in &infos {
            let set = edges.entry(*fid).or_default();
            for &c in &info.calls {
                if infos.contains_key(&c) && c != *fid {
                    if set.insert(c) {
                        *indeg.entry(c).or_insert(0) += 1;
                    }
                }
            }
        }
        let mut roots: Vec<u32> = indeg
            .iter()
            .filter(|(_, d)| **d == 0)
            .map(|(id, _)| *id)
            .collect();
        roots.extend(main_def);
        roots.sort_unstable_by_key(|id| (Some(*id) != main_def, *id));
        roots.dedup();
        // A witness is a path from an entry point avoiding the target. Visit
        // neighbors in definition order so equally short witnesses are stable.
        let witness = |goal: u32, blocked: u32| -> Option<String> {
            let mut parent = HashMap::new();
            let mut queue = std::collections::VecDeque::new();
            for &root in &roots {
                if root != blocked {
                    parent.insert(root, root);
                    queue.push_back(root);
                }
            }
            while let Some(mut id) = queue.pop_front() {
                if id == goal {
                    let mut path = Vec::new();
                    loop {
                        path.push(format!("`{}`", infos[&id].name));
                        if parent[&id] == id { break; }
                        id = parent[&id];
                    }
                    path.reverse();
                    return Some(path.join(" -> "));
                }
                for &next in &edges[&id] {
                    if next != blocked && !parent.contains_key(&next) {
                        parent.insert(next, id);
                        queue.push_back(next);
                    }
                }
            }
            None
        };
        for (fid, info) in &infos {
            for &(target, span) in &info.bails {
                if *fid == target {
                    continue;
                }
                let tname = infos
                    .get(&target)
                    .map(|x| x.name.clone())
                    .unwrap_or_else(|| format!("fn#{}", target));
                if let Some(path) = witness(*fid, target) {
                    let error = match &self.defs[target as usize].kind {
                        DefKind::Fn(f) => match f.ret.strip_refined() {
                            Ty::ErrorUnion(_, e) => self.ty_string(e),
                            _ => "E".into(),
                        },
                        _ => "E".into(),
                    };
                    let d = Diagnostic::error(
                        "E0702",
                        format!(
                            "`bail ... to {}` has no matching active `{}` frame on call path",
                            tname, tname
                        ),
                        span,
                    )
                    .primary_label(
                        span,
                        format!("`{}` is not active on all paths reaching this `bail`", tname),
                    )
                    .note(format!("called from {path} (missing `{tname}`)"))
                    .help(format!(
                        "call `{}` only within `{tname}`'s dynamic call tree, or return `T ! {error}` with `?`",
                        info.name
                    ));
                    self.diagnostics.push(d);
                }
            }
        }

        // M14: validate mutable globals referenced by each thread worker and
        // record the mutable set for per-worker snapshotting at spawn.
        let mut thread_ids: Vec<u32> = infos
            .iter()
            .filter(|(_, info)| info.is_thread)
            .map(|(id, _)| *id)
            .collect();
        thread_ids.sort_unstable();
        for tid in thread_ids {
            let mut seen: HashSet<u32> = HashSet::new();
            let mut stack = vec![tid];
            let mut global_ids: Vec<u32> = Vec::new();
            let mut global_span: HashMap<u32, Span> = HashMap::new();
            while let Some(fid) = stack.pop() {
                if !seen.insert(fid) {
                    continue;
                }
                if let Some(info) = infos.get(&fid) {
                    for &(d, sp) in &info.refs {
                        let is_global = self
                            .defs
                            .get(d as usize)
                            .map(|def| matches!(def.kind, DefKind::Global(_)))
                            .unwrap_or(false);
                        if is_global {
                            if !global_ids.contains(&d) {
                                global_ids.push(d);
                            }
                            global_span.entry(d).or_insert(sp);
                        }
                    }
                    for &c in &info.calls {
                        stack.push(c);
                    }
                }
            }
            global_ids.sort_unstable();
            let mut mutable_globals = Vec::new();
            for d in global_ids {
                let Some(DefKind::Global(g)) = self.defs.get(d as usize).map(|x| x.kind.clone()) else {
                    continue;
                };
                if g.kind != BindingKind::Var {
                    continue;
                }
                mutable_globals.push(d);
                if let Some(ty) = &g.ty {
                    if let Some(reason) = self.flat_violation(ty, &mut Vec::new()) {
                        let tname = infos.get(&tid).map(|x| x.name.clone()).unwrap_or_default();
                        let msg = format!(
                            "mutable global `{}` accessed by `thread fn {}` is not Flat (Send): contains {}",
                            g.name, tname, reason
                        );
                        if !self.diagnostics.iter().any(|diag| diag.message == msg) {
                            let sp = global_span.get(&d).copied().unwrap_or(g.span);
                            self.err("E1004", msg, sp);
                        }
                    }
                }
            }
            self.computed_thread_globals.insert(tid, mutable_globals);
        }
    }

    // ------------------------------------------------------------------
    // Statements, blocks, patterns and expressions live in check_expr.rs
    // ------------------------------------------------------------------

}

fn subst_generic_arg_inst(
    s: &mut Sema,
    arg: &GenericArg,
    owner: DefId,
    args: &[GenericArg],
) -> GenericArg {
    match arg {
        GenericArg::Type(t) => GenericArg::Type(s.subst_ty_inst(t, owner, args)),
        GenericArg::Const(c) => GenericArg::Const(c.subst(owner, args)),
    }
}

fn node_of_type(
    module: usize,
    loaded: &LoadedProgram,
    _arg: NodeId,
    _t: TypeNode,
) -> NodeId {
    // Helper kept for defensive TypeArg matching; return `_arg` itself.
    let _ = (module, loaded);
    _arg
}

include!("check_expr.rs");

include!("check_fragment.rs");

include!("check_contracts.rs");

include!("generics.rs");
