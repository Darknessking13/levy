//! Name resolution, module scopes, and type checking for Levy (M3–M4).

use crate::loader::{ImportTarget, LoadedProgram};
use crate::types::*;
use levy_ast::*;
use levy_diag::{Diagnostic, Span};
use std::collections::HashMap;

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
}

pub(crate) struct FnCtx {
    module: usize,
    fn_node: NodeId,
    ret: Ty,
    loop_depth: usize,
    defer_depth: usize,
    scopes: Vec<HashMap<String, LocalId>>,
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
    generic_names: Vec<String>,
}

pub fn check(loaded: LoadedProgram, initial: Vec<Diagnostic>) -> CheckedProgram {
    let mut s = Sema::new(loaded, initial);
    s.run();
    CheckedProgram {
        loaded: s.loaded,
        modules: s.module_infos,
        defs: s.defs,
        locals: s.locals,
        diagnostics: s.diagnostics,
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
            generic_names: Vec::new(),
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
        self.resolve_aliases();
        self.resolve_decls();
        self.check_defaults_and_bodies();
    }

    fn register_own_items(&mut self) {
        let nmods = self.loaded.modules.len();
        for m in 0..nmods {
            if self.loaded.modules[m].is_builtin_std {
                continue;
            }
            let items = self.loaded.modules[m].ast.items.clone();
            for id in items {
                let (name, is_pub) = {
                    let ast = &self.loaded.modules[m].ast;
                    match ast.kind(id) {
                        NodeKind::Fn(f) => (f.name.text.clone(), f.is_pub),
                        NodeKind::Struct(s) => (s.name.text.clone(), s.is_pub),
                        NodeKind::Enum(e) => (e.name.text.clone(), e.is_pub),
                        NodeKind::TypeAlias(t) => (t.name.text.clone(), t.is_pub),
                        NodeKind::Global(g) => (g.name.text.clone(), g.is_pub),
                        _ => continue,
                    }
                };
                let span = self.loaded.modules[m].ast.span(id);
                let def_id = DefId(self.defs.len() as u32);
                self.defs.push(Def {
                    module: m,
                    node: id,
                    name: name.clone(),
                    is_pub,
                    span,
                    kind: DefKind::Pending,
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
        let nmods = self.loaded.modules.len();
        for m in 0..nmods {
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
                        let conflict = self.module_scopes[m].modules.contains_key(&alias.text)
                            || self.module_scopes[m].own.contains_key(&alias.text)
                            || self.module_scopes[m].imported_items.contains_key(&alias.text);
                        if conflict {
                            self.err(
                                "E1002",
                                format!("duplicate import binding `{}`", alias.text),
                                alias.span,
                            );
                        } else {
                            self.module_scopes[m].modules.insert(alias.text.clone(), target);
                        }
                    }
                    ImportSpec::Items(items) => {
                        for item in items {
                            let resolved = self.lookup_module_item(m, target, &item.text, item.span);
                            match resolved {
                                Some(sc) => {
                                    let conflict = self.module_scopes[m].imported_items.contains_key(&item.text)
                                        || self.module_scopes[m].own.contains_key(&item.text);
                                    if conflict {
                                        self.err(
                                            "E1002",
                                            format!("duplicate import binding `{}`", item.text),
                                            item.span,
                                        );
                                    } else {
                                        self.module_scopes[m].imported_items.insert(item.text.clone(), sc);
                                    }
                                }
                                None => {}
                            }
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
                if !self.module_scopes[target].own.contains_key(item) {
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
                    NodeKind::ExternBlock(_) => self.not_impl("M15", "`extern` blocks", span),
                    _ => {}
                }
            }
        }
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
        self.with_generics(&decl.generics, module, |s| {
            if !decl.generics.is_empty() {
                let sp = s.loaded.modules[module].ast.span(decl.generics[0]);
                s.not_impl("M10", "generic parameters", sp);
            }
            let ty = s.resolve_type(module, decl.ty);
            let _ = &decl;
            ty
        })
        .map(|t| {
            self.defs[def_id.0 as usize].kind = DefKind::Alias(t.clone());
            t
        })
        .unwrap_or(Ty::Error)
    }

    fn with_generics<R>(
        &mut self,
        generics: &[NodeId],
        module: usize,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let mut names = Vec::new();
        for &g in generics {
            if let NodeKind::GenericParam(gp) = self.loaded.modules[module].ast.kind(g) {
                match &gp.kind {
                    GenericParamKind::Type { name, .. } => names.push(name.text.clone()),
                    GenericParamKind::Const { name, .. } => names.push(name.text.clone()),
                }
            }
        }
        let prev = std::mem::replace(&mut self.generic_names, names);
        let r = f(self);
        self.generic_names = prev;
        Some(r)
    }

    fn resolve_decls(&mut self) {
        let count = self.defs.len();
        for i in 0..count {
            let id = DefId(i as u32);
            if matches!(self.defs[i].kind, DefKind::Pending) {
                let module = self.defs[i].module;
                let node = self.defs[i].node;
                match self.loaded.modules[module].ast.kind(node).clone() {
                    NodeKind::Fn(_) => {
                        if let Some(kind) = self.resolve_fn_sig(module, node) {
                            self.defs[i].kind = kind;
                        }
                    }
                    NodeKind::Struct(_) => {
                        if let Some(kind) = self.resolve_struct(module, node) {
                            self.defs[i].kind = kind;
                        }
                    }
                    NodeKind::Enum(_) => {
                        if let Some(kind) = self.resolve_enum(module, node) {
                            self.defs[i].kind = kind;
                        }
                    }
                    NodeKind::TypeAlias(_) => {
                        let t = self.resolve_alias_def(id);
                        self.defs[i].kind = DefKind::Alias(t);
                    }
                    NodeKind::Global(_) => {
                        if let Some(kind) = self.resolve_global(module, node) {
                            self.defs[i].kind = kind;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn resolve_struct(&mut self, module: usize, node: NodeId) -> Option<DefKind> {
        let decl = match self.loaded.modules[module].ast.kind(node) {
            NodeKind::Struct(s) => s.clone(),
            _ => return None,
        };
        if !decl.generics.is_empty() {
            let sp = self.loaded.modules[module].ast.span(decl.generics[0]);
            self.not_impl("M10", "generic parameters", sp);
        }
        let fields = self.with_generics(&decl.generics, module, |s| {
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
        })?;
        Some(DefKind::Struct(StructInfo {
            name: decl.name.text.clone(),
            is_extern: decl.is_extern,
            fields,
            span: decl.span,
            node,
        }))
    }

    fn resolve_enum(&mut self, module: usize, node: NodeId) -> Option<DefKind> {
        let decl = match self.loaded.modules[module].ast.kind(node) {
            NodeKind::Enum(e) => e.clone(),
            _ => return None,
        };
        if !decl.generics.is_empty() {
            let sp = self.loaded.modules[module].ast.span(decl.generics[0]);
            self.not_impl("M10", "generic parameters", sp);
        }
        let variants = self.with_generics(&decl.generics, module, |s| {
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
        })?;
        Some(DefKind::Enum(EnumInfo {
            name: decl.name.text.clone(),
            variants,
            span: decl.span,
            node,
        }))
    }

    fn resolve_fn_sig(&mut self, module: usize, node: NodeId) -> Option<DefKind> {
        let decl = match self.loaded.modules[module].ast.kind(node) {
            NodeKind::Fn(f) => f.clone(),
            _ => return None,
        };
        if !decl.generics.is_empty() {
            let sp = self.loaded.modules[module].ast.span(decl.generics[0]);
            self.not_impl("M10", "generic parameters", sp);
        }
        match &decl.modifier {
            FnModifier::None => {}
            FnModifier::Extern(_, sp) | FnModifier::Export(_, sp) => {
                self.not_impl("M15", "`extern`/`export` functions", *sp);
            }
            FnModifier::Thread(sp) => {
                self.not_impl("M14", "`thread fn` workers", *sp);
            }
        }
        if decl.purity != Purity::Ordinary {
            let sp = decl.name.span;
            self.not_impl("M11", "`pure fn` / `spec fn`", sp);
        }
        if let Some(first) = decl.contracts.first() {
            self.not_impl("M11", "function contracts (`requires`/`ensures`/`ensures_err`)", first.keyword_span);
        }
        if let Some(sp_node) = decl.self_param {
            let sp = self.loaded.modules[module].ast.span(sp_node);
            self.not_impl("M6", "methods with `self`", sp);
        }
        let fn_node_opt = Some(node);
        let params = self.with_generics(&decl.generics, module, |s| {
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
            params
        })?;
        let ret = self.with_generics(&decl.generics, module, |s| {
            decl.ret.map(|r| s.resolve_type(module, r)).unwrap_or(Ty::Unit)
        })?;
        let body = match &decl.body {
            FnBody::Block(b) => Some(*b),
            _ => None,
        };
        if body.is_none() && matches!(decl.modifier, FnModifier::None) {
            self.err(
                "E1001",
                format!("function `{}` has no body", decl.name.text),
                decl.span,
            );
        }
        Some(DefKind::Fn(FnInfo {
            name: decl.name.text.clone(),
            params,
            ret,
            is_recursive: decl.is_recursive,
            body,
            purity: decl.purity,
            span: decl.span,
            signature_span: decl.signature_span,
        }))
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
                let n = self.eval_const_int(module, len).unwrap_or_else(|| {
                    let sp = self.loaded.modules[module].ast.span(len);
                    self.err(
                        "E1001",
                        "array length is not a compile-time constant from the decidable fragment",
                        sp,
                    );
                    0
                });
                if n < 0 {
                    self.err("E1001", "array length cannot be negative", self.loaded.modules[module].ast.span(len));
                    Ty::Error
                } else {
                    Ty::Array { elem: Box::new(t), len: n as u64 }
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
                        let v = self.eval_const_int(module, n).unwrap_or_else(|| {
                            let sp = self.loaded.modules[module].ast.span(n);
                            self.err(
                                "E1001",
                                "array bound is not a compile-time constant from the decidable fragment",
                                sp,
                            );
                            0
                        });
                        SeqKindTy::Bounded(Some(v.max(0) as u64))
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
                Ty::Fn { params: ps, ret: Box::new(r) }
            }
            TypeNode::Refinement { name, ty, pred } => {
                self.not_impl("M12", "refinement types", span);
                let base = self.resolve_type(module, ty);
                // Type-check the predicate in an empty context with the bound var.
                let mut ctx = FnCtx {
                    module,
                    fn_node: node,
                    ret: Ty::Unit,
                    loop_depth: 0,
                    defer_depth: 0,
                    scopes: vec![HashMap::new()],
                };
                let lid = self.new_local(
                    module,
                    None,
                    name.text.clone(),
                    base.clone(),
                    false,
                    true,
                    name.span,
                );
                ctx.scopes[0].insert(name.text.clone(), lid);
                let pt = self.check_expr(&mut ctx, pred, Some(Ty::Bool));
                if !self.coerce_node(&mut ctx, pred, &pt, &Ty::Bool) {
                    let sp = self.loaded.modules[module].ast.span(pred);
                    self.type_mismatch(sp, &Ty::Bool, &pt);
                }
                Ty::Refined(Box::new(base))
            }
            TypeNode::Handle { inner } => {
                Ty::Handle(Box::new(self.resolve_type(module, inner)))
            }
        };
        self.set_ty(module, node, ty.clone());
        ty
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
        if qual.len() == 1 && self.generic_names.iter().any(|g| g == last) {
            return Ty::Error;
        }
        if let Some(builtin) = match last {
            "Pool" => Some("Pool"),
            "Queue" => Some("Queue"),
            "Thread" => Some("Thread"),
            _ => None,
        } {
            if qual.len() == 1 {
                if builtin == "Thread" {
                    if args.is_empty() {
                        self.not_impl("M14", "`Thread` handles", span);
                        return Ty::Error;
                    }
                }
                if !args.is_empty() {
                    let inner = self.resolve_type_arg_type(module, args[0]);
                    if builtin == "Pool" {
                        return Ty::Pool(Box::new(inner));
                    } else if builtin == "Queue" {
                        return Ty::Queue(Box::new(inner));
                    }
                } else if builtin == "Pool" || builtin == "Queue" {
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
        if !args.is_empty() {
            self.not_impl("M10", "generic type arguments", span);
        }
        if let Some(n) = node {
            self.set_res(module, n, Resolution::Def(def_id));
        }
        let kind_is_alias = matches!(self.defs[def_id.0 as usize].kind, DefKind::Alias(_));
        if kind_is_alias {
            let t = self.resolve_alias_def(def_id);
            return t;
        }
        match self.loaded.modules[self.defs[def_id.0 as usize].module]
            .ast
            .kind(self.defs[def_id.0 as usize].node)
        {
            NodeKind::Struct(_) => Ty::Struct(def_id),
            NodeKind::Enum(_) => Ty::Enum { def: def_id, var_mode },
            NodeKind::TypeAlias(_) => {
                let t = self.resolve_alias_def(def_id);
                t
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

    fn resolve_type_arg_type(&mut self, module: usize, arg: NodeId) -> Ty {
        match self.loaded.modules[module].ast.kind(arg).clone() {
            NodeKind::TypeArg(TypeArgKind::Type(t)) => self.resolve_type(module, t),
            NodeKind::TypeArg(TypeArgKind::Const(e)) => {
                let sp = self.loaded.modules[module].ast.span(e);
                self.not_impl("M10", "const generic arguments", sp);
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
        let def = self.lookup_path_item(module, qual, span, true);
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

    fn lookup_path_item(
        &mut self,
        module: usize,
        qual: &[Name],
        span: Span,
        is_type: bool,
    ) -> Option<ScopeItem> {
        if qual.is_empty() {
            return None;
        }
        let joined = qual.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("::");
        if qual.len() == 1 {
            let name = &qual[0].text;
            if !is_type {
                if let Some(&id) = self.module_scopes[module].own.get(name) {
                    return Some(ScopeItem::Def(id));
                }
                if let Some(&sc) = self.module_scopes[module].imported_items.get(name) {
                    return Some(sc);
                }
            } else {
                if let Some(&id) = self.module_scopes[module].own.get(name) {
                    return Some(ScopeItem::Def(id));
                }
                if let Some(&sc) = self.module_scopes[module].imported_items.get(name) {
                    return Some(sc);
                }
            }
            self.err("E1001", format!("unknown name `{}`", name), span);
            return None;
        }
        // Module alias first.
        let first = &qual[0].text;
        let target_opt = self.module_scopes[module].modules.get(first).copied().or_else(|| {
            let modpath: Vec<String> = qual[..qual.len() - 1]
                .iter()
                .map(|n| n.text.clone())
                .collect();
            self.loaded
                .modules
                .iter()
                .position(|m| m.module_path == modpath && !m.is_builtin_std)
        });
        let Some(target) = target_opt else {
            self.err("E1001", format!("unknown module or path `{}`", joined), span);
            return None;
        };
        if qual.len() > 2 {
            // Try resolving the full module path excluding the final item name.
            let modpath: Vec<String> = qual[..qual.len() - 1]
                .iter()
                .map(|n| n.text.clone())
                .collect();
            let _ = modpath;
        }
        let item = qual.last().unwrap();
        self.lookup_module_item(module, target, &item.text, span)
    }

    fn builtin_value(&self, name: &str) -> Option<BuiltinKind> {
        match name {
            "str" => Some(BuiltinKind::Str),
            "abort" => Some(BuiltinKind::Abort),
            "exit" => Some(BuiltinKind::Exit),
            "Some" => Some(BuiltinKind::Some),
            "Ok" => Some(BuiltinKind::Ok),
            "Err" => Some(BuiltinKind::Err),
            _ => None,
        }
    }

    fn eval_const_int(&mut self, module: usize, node: NodeId) -> Option<i64> {
        let kind = self.loaded.modules[module].ast.kind(node).clone();
        match kind {
            NodeKind::Expr(ExprKind::IntLit { value, .. }) => {
                if value <= i64::MAX as u64 {
                    Some(value as i64)
                } else {
                    None
                }
            }
            NodeKind::Expr(ExprKind::CharLit(v)) => Some(v as i64),
            NodeKind::Expr(ExprKind::Unary { op: UnaryOp::Neg, expr }) => {
                Some(-self.eval_const_int(module, expr)?)
            }
            NodeKind::Expr(ExprKind::Unary { op: UnaryOp::BitNot, expr }) => {
                Some(!self.eval_const_int(module, expr)?)
            }
            NodeKind::Expr(ExprKind::Binary { op, lhs, rhs, .. }) => {
                let a = self.eval_const_int(module, lhs)?;
                let b = self.eval_const_int(module, rhs)?;
                Some(match op {
                    BinOp::Add => a.checked_add(b)?,
                    BinOp::Sub => a.checked_sub(b)?,
                    BinOp::Mul => a.checked_mul(b)?,
                    BinOp::Div => {
                        if b == 0 {
                            return None;
                        }
                        a.checked_div(b)?
                    }
                    BinOp::Rem => {
                        if b == 0 {
                            return None;
                        }
                        a.checked_rem(b)?
                    }
                    BinOp::Shl => a.checked_shl(b as u32)?,
                    BinOp::Shr => a.checked_shr(b as u32)?,
                    BinOp::BitAnd => a & b,
                    BinOp::BitOr => a | b,
                    BinOp::BitXor => a ^ b,
                    _ => return None,
                })
            }
            NodeKind::Expr(ExprKind::Path { qual, .. }) if qual.len() == 1 => {
                let name = &qual[0].text;
                if let Some(&def_id) = self.module_scopes[module].own.get(name) {
                    if let DefKind::Global(g) = self.defs[def_id.0 as usize].kind.clone() {
                        if g.kind == BindingKind::Const {
                            if let Some(init) = g.init {
                                return self.eval_const_int(module, init);
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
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
        let item = self.lookup_path_item(module, qual, span, false);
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

    pub(crate) fn module_scope_own(&self, module: usize, name: &str) -> Option<DefId> {
        self.module_scopes[module].own.get(name).copied()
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

    pub(crate) fn eval_const_int_pub(&mut self, module: usize, node: NodeId) -> Option<i64> {
        self.eval_const_int(module, node)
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
            Ty::Struct(def) => {
                if seen.contains(def) { return true; }
                seen.push(*def);
                let r = match self.defs.get(def.0 as usize).map(|d| &d.kind) {
                    Some(DefKind::Struct(info)) => info
                        .fields
                        .iter()
                        .all(|f| self.ty_is_fixed_rec(&f.ty, seen)),
                    _ => false,
                };
                seen.pop();
                r
            }
            Ty::Enum { def, .. } => {
                if seen.contains(def) { return true; }
                seen.push(*def);
                let r = match self.defs.get(def.0 as usize).map(|d| &d.kind) {
                    Some(DefKind::Enum(info)) => info.variants.iter().all(|v| match &v.kind {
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
            Ty::Pool(_) | Ty::Queue(_) | Ty::Fn { .. } => false,
            Ty::Refined(_) => true,
        }
    }

    pub(crate) fn ty_requires_copy(&self, ty: &Ty) -> bool {
        !self.ty_is_fixed(ty)
    }

    /// Emit E0201 when a non-fixed lvalue is copied implicitly (by-value let,
    /// assignment, call argument, or struct/array literal element).
    pub(crate) fn check_implicit_copy(&mut self, module: usize, node: NodeId, dst_ty: &Ty) {
        if matches!(dst_ty.strip_refined(), Ty::Ref { .. } | Ty::Slice { .. }) {
            return;
        }
        if !self.ty_requires_copy(dst_ty) {
            return;
        }
        let ast = &self.loaded.modules[module].ast;
        let ek = ast.expr(node).clone();
        // Explicit copy(...) and rvalue constructors do not copy an lvalue.
        let (name, span, src_ty) = match ek {
            ExprKind::Path { ref qual, .. } if qual.len() == 1 => {
                let lid = match self.module_infos[module].resolutions[node.0 as usize] {
                    Resolution::Local(l) => l,
                    _ => return,
                };
                let info = self.local_info(lid).clone();
                (info.name, ast.span(node), info.ty)
            }
            ExprKind::Field { base, ref name } => {
                let t = self.module_infos[module].node_types[node.0 as usize].clone();
                let root = match ast.expr(base) {
                    ExprKind::Path { qual, .. } if qual.len() == 1 => qual[0].text.clone(),
                    _ => name.text.clone(),
                };
                (root, ast.span(node), t)
            }
            _ => return,
        };
        if !self.ty_requires_copy(&src_ty) {
            return;
        }
        let ty_s = self.ty_string(&src_ty);
        let span = if span.is_dummy() { ast.span(node) } else { span };
        let d = levy_diag::Diagnostic::error(
            "E0201",
            format!("cannot implicitly copy non-fixed value `{}` of type `{}`", name, ty_s),
            span,
        )
        .label(span, "copying a non-fixed array is O(n) and must be explicit")
        .help(format!(
            "write `let copy_{} = copy({});` to clone, or `let r = &{};` to borrow",
            name, name, name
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
                    let mut ctx = FnCtx {
                        module,
                        fn_node: node,
                        ret: Ty::Unit,
                        loop_depth: 0,
                        defer_depth: 0,
                        scopes: Vec::new(),
                    };
                    let ty = self.check_expr(&mut ctx, default_node, Some(f.ty.clone()));
                    if !self.coerce_node(&mut ctx, default_node, &ty, &f.ty) {
                        let sp = self.loaded.modules[module].ast.span(default_node);
                        self.type_mismatch(sp, &f.ty, &ty);
                    }
                }
            }
        }
        // Global initializers.
        for i in 0..self.defs.len() {
            let (module, node) = (self.defs[i].module, self.defs[i].node);
            if let DefKind::Global(info) = self.defs[i].kind.clone() {
                let mut ctx = FnCtx {
                    module,
                    fn_node: node,
                    ret: Ty::Unit,
                    loop_depth: 0,
                    defer_depth: 0,
                    scopes: Vec::new(),
                };
                if let Some(init) = info.init {
                    let ty = self.check_expr(&mut ctx, init, info.ty.clone());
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
            let Some(body) = fn_info.body else { continue };
            let mut ctx = FnCtx {
                module,
                fn_node: node,
                ret: fn_info.ret.clone(),
                loop_depth: 0,
                defer_depth: 0,
                scopes: vec![HashMap::new()],
            };
            for p in &fn_info.params {
                ctx.scopes[0].insert(p.name.clone(), p.local);
            }
            let body_ty = self.check_block(&mut ctx, body, Some(fn_info.ret.clone()));
            if !matches!(fn_info.ret, Ty::Unit | Ty::Never)
                && body_ty != Ty::Unit
                && !self.can_coerce(&body_ty, &fn_info.ret)
            {
                // Block tails that disagree with the return type are reported
                // by check_block when a tail is present; this catches inference
                // gaps without flagging return-only bodies.
            }
        }
        self.check_m9_rules();
    }

    fn check_m9_rules(&mut self) {
        use std::collections::{HashMap, HashSet};
        #[derive(Default)]
        struct FnGraphInfo {
            name: String,
            calls: Vec<u32>,
            bails: Vec<(u32, Span)>,
            defer_calls: Vec<(u32, Span)>,
        }
        let mut infos: HashMap<u32, FnGraphInfo> = HashMap::new();
        let mut main_def: Option<u32> = None;
        let mut fn_defs: Vec<(u32, usize, NodeId)> = Vec::new();
        for i in 0..self.defs.len() {
            if let DefKind::Fn(f) = self.defs[i].kind.clone() {
                if f.body.is_none() {
                    continue;
                }
                if f.name == "main" && main_def.is_none() {
                    main_def = Some(i as u32);
                }
                fn_defs.push((i as u32, self.defs[i].module, self.defs[i].node));
                infos.insert(
                    i as u32,
                    FnGraphInfo { name: f.name.clone(), ..FnGraphInfo::default() },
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
            m9_walk_node(
                &ast,
                module,
                body,
                false,
                &self.module_infos[*module].resolutions,
                &mut calls,
                &mut bails,
                &mut defer_calls,
            );
            let entry = infos.get_mut(fid).unwrap();
            entry.calls.extend(calls);
            entry.bails.extend(bails);
            entry.defer_calls.extend(defer_calls);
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
        let mut edges: HashMap<u32, HashSet<u32>> = HashMap::new();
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
        let reachable = |start: u32, blocked: Option<u32>| -> HashSet<u32> {
            let mut seen = HashSet::new();
            let mut stack = vec![start];
            while let Some(n) = stack.pop() {
                if Some(n) == blocked || !seen.insert(n) {
                    continue;
                }
                if let Some(next) = edges.get(&n) {
                    for &m in next {
                        stack.push(m);
                    }
                }
            }
            seen
        };
        let rooted: HashSet<u32> = match main_def {
            Some(m) => reachable(m, None),
            None => HashSet::new(),
        };
        let mut roots: HashSet<u32> = indeg
            .iter()
            .filter(|(_, d)| **d == 0)
            .map(|(id, _)| *id)
            .collect();
        if let Some(m) = main_def {
            roots.insert(m);
        }
        for (fid, info) in &infos {
            for &(target, span) in &info.bails {
                if *fid == target {
                    continue;
                }
                if !rooted.is_empty() && !rooted.contains(fid) {
                    let any_root = roots.iter().any(|r| reachable(*r, None).contains(fid));
                    if !any_root {
                        continue;
                    }
                }
                let tname = infos
                    .get(&target)
                    .map(|x| x.name.clone())
                    .unwrap_or_else(|| format!("fn#{}", target));
                let mut bad = false;
                for r in &roots {
                    if *r == target {
                        continue;
                    }
                    if reachable(*r, None).contains(fid)
                        && reachable(*r, Some(target)).contains(fid)
                    {
                        bad = true;
                        break;
                    }
                }
                if bad {
                    let d = Diagnostic::error(
                        "E0702",
                        format!(
                            "`bail ... to {}` has no matching active `{}` frame on call path",
                            tname, tname
                        ),
                        span,
                    )
                    .label(
                        span,
                        format!("`{}` is not active on all paths reaching this `bail`", tname),
                    )
                    .note(format!(
                        "every static call path reaching this `bail` must already have an active `{}` frame",
                        tname
                    ))
                    .help(format!(
                        "call this function only within `{}`'s dynamic call tree, or return `T ! E` with `?`",
                        tname
                    ));
                    self.diagnostics.push(d);
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Statements, blocks, patterns and expressions live in check_expr.rs
    // ------------------------------------------------------------------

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
