//! Whole-program module loader: one file = one module, imports form a DAG.
//!
//! File mapping decision (recorded in docs/DECISIONS.md): `import a::b;` is
//! resolved relative to the importing package's root as `a/b.levy`; a single
//! segment `import util;` resolves to `util.levy`. `std::{io,str,arr,thread}`
//! resolve to library projects under `std/`. Their imports use their own
//! manifests, while all projects share one canonical module cache.

use crate::project::{Project, ProjectError};
use levy_ast::{Ast, NodeKind};
use levy_diag::{Diagnostic, SourceMap, Span};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct LoadedModule {
    pub module_path: Vec<String>,
    pub display_name: String,
    pub source: levy_diag::SourceId,
    pub ast: Ast,
    pub is_builtin_std: bool,
    pub import_targets: Vec<ImportTarget>,
    pub source_text: String,
}

#[derive(Clone, Debug)]
pub enum ImportTarget {
    Module(usize),
    /// The file prefix was found. Sema follows public module bindings in it.
    Reexport {
        module: usize,
        prefix: usize,
    },
    Missing,
}

#[derive(Clone, Debug)]
pub struct LoadedProgram {
    pub modules: Vec<LoadedModule>,
    pub entry: usize,
    /// Import targets precede their consumers, including shared dependencies.
    pub(crate) import_order: Vec<usize>,
}

pub const BUILTIN_STD_MODULES: &[&str] = &["io", "str", "arr", "thread", "testy"];

/// Package indices are local to the project that declared the dependency.
#[derive(Clone, Copy)]
struct PackageRef<'a> {
    project: &'a Project,
    id: usize,
}

impl<'a> PackageRef<'a> {
    fn primary(project: &'a Project) -> Self {
        Self { project, id: 0 }
    }
}

struct Loader<'a> {
    sm: &'a mut SourceMap,
    project: &'a Project,
    modules: Vec<LoadedModule>,
    by_key: HashMap<PathBuf, usize>,
    std_modules: HashMap<String, usize>,
    loading: Vec<PathBuf>,
    import_order: Vec<usize>,
    diagnostics: Vec<Diagnostic>,
}

pub fn load_program(entry_path: &Path, sm: &mut SourceMap) -> (LoadedProgram, Vec<Diagnostic>) {
    load_program_with_root(entry_path, sm, None)
}

pub fn load_program_with_root(
    entry_path: &Path,
    sm: &mut SourceMap,
    root_override: Option<&Path>,
) -> (LoadedProgram, Vec<Diagnostic>) {
    match Project::discover(Some(entry_path), root_override) {
        Ok(project) => load_project(entry_path, sm, &project),
        Err(e) => (
            LoadedProgram {
                modules: vec![empty_entry(sm)],
                entry: 0,
                import_order: vec![],
            },
            vec![Diagnostic::error(e.code, e.message, Span::dummy())],
        ),
    }
}

fn empty_entry(sm: &mut SourceMap) -> LoadedModule {
    LoadedModule {
        module_path: Vec::new(),
        display_name: "entry".to_string(),
        source: sm.add_file("<entry>", ""),
        ast: Ast::new(),
        is_builtin_std: false,
        import_targets: vec![],
        source_text: String::new(),
    }
}

pub fn load_project(
    entry_path: &Path,
    sm: &mut SourceMap,
    project: &Project,
) -> (LoadedProgram, Vec<Diagnostic>) {
    let mut loader = Loader {
        project,
        sm,
        modules: Vec::new(),
        by_key: HashMap::new(),
        std_modules: HashMap::new(),
        loading: Vec::new(),
        import_order: Vec::new(),
        diagnostics: Vec::new(),
    };
    let entry = match loader.load_file(PackageRef::primary(project), entry_path, None, None, None) {
        Some(idx) => idx,
        None => {
            // Failed to read entry file: represent an empty module so callers
            // can still render diagnostics.
            loader.modules.push(empty_entry(loader.sm));
            0
        }
    };
    (
        LoadedProgram {
            modules: loader.modules,
            entry,
            import_order: loader.import_order,
        },
        loader.diagnostics,
    )
}

impl<'a> Loader<'a> {
    fn load_file(
        &mut self,
        package: PackageRef<'_>,
        path: &Path,
        module_path: Option<Vec<String>>,
        at_span: Option<Span>,
        import_chain: Option<String>,
    ) -> Option<usize> {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(&idx) = self.by_key.get(&key) {
            if self.loading.contains(&key) {
                let msg = format!(
                    "cyclic import: `{}`",
                    import_chain.unwrap_or_else(|| key.display().to_string())
                );
                let sp = at_span.unwrap_or_else(Span::dummy);
                self.diagnostics.push(Diagnostic::error("E1001", msg, sp));
            }
            return Some(idx);
        }
        if self.loading.len() >= 128 {
            self.diagnostics.push(Diagnostic::error(
                "E1001",
                "module import nesting limit exceeded",
                at_span.unwrap_or_else(Span::dummy),
            ));
            return None;
        }
        let raw = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                let msg = format!("cannot read module `{}`: {}", path.display(), e);
                let sp = at_span.unwrap_or_else(Span::dummy);
                self.diagnostics.push(Diagnostic::error("E1000", msg, sp));
                return None;
            }
        };
        let display_name = match module_path.as_deref() {
            Some([prefix, name]) if prefix == "std" => format!("std::{name}"),
            _ => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
        };
        let source = self
            .sm
            .add_file_with_path(display_name.clone(), path.to_path_buf(), &raw);
        let norm = self
            .sm
            .file(source)
            .map(|f| f.src.clone())
            .unwrap_or_default();
        let source_text = norm.clone();
        let lexed = levy_lexer::lex(source, &norm);
        self.diagnostics.extend(lexed.diagnostics.clone());
        let parsed = levy_parser::parse(source, &norm, &lexed.tokens);
        self.diagnostics.extend(parsed.diagnostics);
        let ast = parsed.ast;

        let imports: Vec<(Vec<String>, Span)> = ast
            .imports
            .iter()
            .filter_map(|&id| match ast.kind(id) {
                NodeKind::Import(imp) => Some((
                    imp.path.iter().map(|n| n.text.clone()).collect::<Vec<_>>(),
                    imp.path.first().map(|n| n.span).unwrap_or(imp.span),
                )),
                _ => None,
            })
            .collect();
        let import_count = imports.len();
        let idx = self.modules.len();
        let module_path = module_path.unwrap_or_else(|| {
            vec![path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| display_name.clone())]
        });
        self.modules.push(LoadedModule {
            module_path: module_path.clone(),
            display_name,
            source,
            ast,
            is_builtin_std: false,
            import_targets: vec![ImportTarget::Missing; import_count],
            source_text,
        });
        self.by_key.insert(key.clone(), idx);
        self.loading.push(key);

        for (i, (segs, span)) in imports.into_iter().enumerate() {
            let target = self.resolve_import(package, &segs, span, &module_path);
            self.modules[idx].import_targets[i] = target;
        }

        self.loading.pop();
        self.import_order.push(idx);
        Some(idx)
    }

    fn std_source(&self, name: &str) -> Result<(Option<Project>, PathBuf), ProjectError> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(dir) = std::env::var_os("LEVY_STD_DIR") {
            candidates.push(PathBuf::from(dir));
        }
        // The compiler source tree ships std/ at the repository root.
        candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std"));
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for up in ["", "..", "../..", "../../.."] {
                    candidates.push(dir.join(up).join("std"));
                }
            }
        }
        candidates.push(PathBuf::from("std"));
        candidates.extend(
            self.project
                .primary()
                .root
                .ancestors()
                .map(|r| r.join("std")),
        );
        for dir in candidates {
            let root = dir.join(name);
            let manifest = root.join("levy.toml");
            if manifest.is_file() {
                // A broken override must surface its own error, not silently
                // select the compiler's bundled copy.
                let project = Project::discover(None, Some(&root))?;
                let package = project.primary();
                if !package.manifest.as_ref().is_some_and(|m| m.library) {
                    return Err(format!(
                        "{}: std::{name} requires package kind `lib`",
                        manifest.display()
                    )
                    .into());
                }
                let entry = package.entry();
                if !entry.is_file() {
                    return Err(format!(
                        "{}: missing entry `{}`",
                        manifest.display(),
                        entry.display()
                    )
                    .into());
                }
                // Keep a relative LEVY_STD_DIR relative in C #line directives.
                // load_file canonicalizes paths separately for module identity.
                let path = match entry.strip_prefix(&package.root) {
                    Ok(relative) => root.join(relative),
                    Err(_) => entry,
                };
                return Ok((Some(project), path));
            }
            // Preserve existing flat LEVY_STD_DIR installations.
            let flat = root.with_extension("levy");
            if flat.is_file() {
                return Ok((None, flat));
            }
        }
        Err(ProjectError {
            code: "E1000",
            message: format!(
                "cannot locate standard module `std::{name}` (expected std/{name}/levy.toml)"
            ),
        })
    }

    fn ensure_std(&mut self, name: &str, span: Span) -> ImportTarget {
        if let Some(&idx) = self.std_modules.get(name) {
            return ImportTarget::Module(idx);
        }
        let (project, path) = match self.std_source(name) {
            Ok(source) => source,
            Err(e) => {
                self.diagnostics
                    .push(Diagnostic::error(e.code, e.message, span));
                return ImportTarget::Missing;
            }
        };
        match self.load_file(
            PackageRef::primary(project.as_ref().unwrap_or(self.project)),
            &path,
            Some(vec!["std".to_string(), name.to_string()]),
            Some(span),
            Some(format!("std::{name}")),
        ) {
            Some(idx) => {
                self.std_modules.insert(name.to_owned(), idx);
                ImportTarget::Module(idx)
            }
            None => ImportTarget::Missing,
        }
    }

    fn resolve_import(
        &mut self,
        package: PackageRef<'_>,
        segs: &[String],
        span: Span,
        from: &[String],
    ) -> ImportTarget {
        if segs.is_empty() {
            return ImportTarget::Missing;
        }
        if segs[0] == "std" {
            if segs.len() == 2 && BUILTIN_STD_MODULES.contains(&segs[1].as_str()) {
                return self.ensure_std(&segs[1], span);
            }
            let sp = if span.is_dummy() { Span::dummy() } else { span };
            self.diagnostics.push(Diagnostic::error(
                "E1001",
                format!("unknown standard module `{}`", segs.join("::")),
                sp,
            ));
            return ImportTarget::Missing;
        }
        let owner = &package.project.packages[package.id];
        let dependency = owner.dependencies.get(&segs[0]);
        let package = PackageRef {
            id: dependency.map_or(package.id, |dep| dep.package),
            ..package
        };
        let root = &package.project.packages[package.id].root;
        let file_for = |len| match dependency {
            Some(dep) if len == 1 => dep.file.clone(),
            Some(_) => root.join(segs[1..len].join("/")).with_extension("levy"),
            None => root.join(segs[..len].join("/")).with_extension("levy"),
        };
        // Prefer a real file over a re-export. Any remaining segments must
        // be public bindings; do not search unrelated loaded modules.
        let mut prefix = segs.len();
        let mut p = file_for(prefix);
        while prefix > 1 && !p.is_file() {
            prefix -= 1;
            p = file_for(prefix);
        }
        if !p.is_file() {
            let mut chain = from.join("::");
            if !chain.is_empty() {
                chain.push_str(" -> ");
            }
            chain.push_str(&segs.join("::"));
            self.diagnostics.push(
                Diagnostic::error(
                    "E1001",
                    format!(
                        "module `{}` not found (expected file `{}`)",
                        segs.join("::"),
                        file_for(segs.len()).display()
                    ),
                    span,
                )
                .note(format!("import path: {}", chain)),
            );
            return ImportTarget::Missing;
        }
        let chain = format!("{}{}", from.join("::"), {
            if from.is_empty() {
                segs.join("::")
            } else {
                format!(" -> {}", segs.join("::"))
            }
        });
        match self.load_file(
            package,
            &p,
            Some(segs[..prefix].to_vec()),
            Some(span),
            Some(chain),
        ) {
            Some(module) if prefix < segs.len() => ImportTarget::Reexport { module, prefix },
            Some(idx) => ImportTarget::Module(idx),
            None => ImportTarget::Missing,
        }
    }
}
