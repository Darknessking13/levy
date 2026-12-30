//! Whole-program module loader: one file = one module, imports form a DAG.
//!
//! File mapping decision (recorded in docs/DECISIONS.md): `import a::b;` is
//! resolved relative to the entry file's directory as `a/b.levy`; a single
//! segment `import util;` resolves to `util.levy`. `std::{io,str,arr,thread}`
//! resolve to the shipped Levy sources under the compiler's `std/` directory
//! and are checked like ordinary modules.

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
    Missing,
}

#[derive(Clone, Debug)]
pub struct LoadedProgram {
    pub modules: Vec<LoadedModule>,
    pub entry: usize,
}

pub const BUILTIN_STD_MODULES: &[&str] = &["io", "str", "arr", "thread"];

struct Loader<'a> {
    sm: &'a mut SourceMap,
    root: PathBuf,
    modules: Vec<LoadedModule>,
    by_key: HashMap<String, usize>,
    loading: Vec<String>,
    diagnostics: Vec<Diagnostic>,
}

pub fn load_program(
    entry_path: &Path,
    sm: &mut SourceMap,
) -> (LoadedProgram, Vec<Diagnostic>) {
    load_program_with_root(entry_path, sm, None)
}

pub fn load_program_with_root(
    entry_path: &Path,
    sm: &mut SourceMap,
    root_override: Option<&Path>,
) -> (LoadedProgram, Vec<Diagnostic>) {
    // Author decision: module root is --root if given, else the nearest folder
    // containing levy.toml while walking up from the entry file, else the
    // entry file's own folder.
    let entry_dir = entry_path
        .parent()
        .map(|p| if p.as_os_str().is_empty() { PathBuf::from(".") } else { p.to_path_buf() })
        .unwrap_or_else(|| PathBuf::from("."));
    let root = if let Some(r) = root_override {
        r.to_path_buf()
    } else {
        let abs = std::fs::canonicalize(entry_path).ok();
        let start = abs.as_ref().and_then(|p| p.parent().map(|x| x.to_path_buf()))
            .unwrap_or_else(|| entry_dir.clone());
        let mut found = None;
        let mut cur = Some(start.as_path());
        while let Some(d) = cur {
            if d.join("levy.toml").is_file() {
                found = Some(d.to_path_buf());
                break;
            }
            cur = d.parent();
        }
        found.unwrap_or(entry_dir)
    };
    let mut loader = Loader {
        sm,
        root,
        modules: Vec::new(),
        by_key: HashMap::new(),
        loading: Vec::new(),
        diagnostics: Vec::new(),
    };
    let key = format!("entry:{}", entry_path.display());
    let entry = match loader.load_file(&key, entry_path, None, None, None) {
        Some(idx) => idx,
        None => {
            // Failed to read entry file: represent an empty module so callers
            // can still render diagnostics.
            loader.modules.push(LoadedModule {
                module_path: Vec::new(),
                display_name: "entry".to_string(),
                source: loader.sm.add_file("<entry>", ""),
                ast: Ast::new(),
                is_builtin_std: false,
                import_targets: Vec::new(),
                source_text: String::new(),
            });
            0
        }
    };
    (
        LoadedProgram { modules: loader.modules, entry },
        loader.diagnostics,
    )
}

impl<'a> Loader<'a> {
    fn load_file(
        &mut self,
        key: &str,
        path: &Path,
        module_path: Option<Vec<String>>,
        at_span: Option<Span>,
        import_chain: Option<String>,
    ) -> Option<usize> {
        if let Some(&idx) = self.by_key.get(key) {
            if self.loading.iter().any(|k| k == key) {
                let msg = format!(
                    "cyclic import: `{}`",
                    import_chain.unwrap_or_else(|| key.to_string())
                );
                let sp = at_span.unwrap_or_else(Span::dummy);
                self.diagnostics.push(Diagnostic::error("E1001", msg, sp));
            }
            return Some(idx);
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
        let display_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let source = self.sm.add_file_with_path(display_name.clone(), path.to_path_buf(), &raw);
        let norm = self.sm.file(source).map(|f| f.src.clone()).unwrap_or_default();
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
        self.by_key.insert(key.to_string(), idx);
        self.loading.push(key.to_string());

        for (i, (segs, span)) in imports.into_iter().enumerate() {
            let target = self.resolve_import(&segs, span, &module_path);
            self.modules[idx].import_targets[i] = target;
        }

        self.loading.pop();
        Some(idx)
    }

    fn std_file(&self, name: &str) -> Option<PathBuf> {
        let file = format!("{}.levy", name);
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(dir) = std::env::var("LEVY_STD_DIR") {
            candidates.push(PathBuf::from(dir).join(&file));
        }
        // The compiler source tree ships std/ at the repository root.
        candidates.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../std")
                .join(&file),
        );
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for up in ["", "..", "../..", "../../.."] {
                    candidates.push(dir.join(up).join("std").join(&file));
                }
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("std").join(&file));
        }
        candidates.push(Path::new("std").join(&file));
        let mut root = Some(self.root.as_path());
        while let Some(r) = root {
            candidates.push(r.join("std").join(&file));
            root = r.parent();
        }
        candidates.into_iter().find(|p| p.is_file())
    }

    fn ensure_std(&mut self, name: &str, span: Span) -> ImportTarget {
        let key = format!("std::{}", name);
        if let Some(&idx) = self.by_key.get(&key) {
            return ImportTarget::Module(idx);
        }
        let Some(path) = self.std_file(name) else {
            let sp = if span.is_dummy() { Span::dummy() } else { span };
            self.diagnostics.push(Diagnostic::error(
                "E1000",
                format!("cannot locate standard module `std::{}` (expected std/{}.levy)", name, name),
                sp,
            ));
            return ImportTarget::Missing;
        };
        match self.load_file(
            &key,
            &path,
            Some(vec!["std".to_string(), name.to_string()]),
            Some(span),
            Some(key.clone()),
        ) {
            Some(idx) => ImportTarget::Module(idx),
            None => ImportTarget::Missing,
        }
    }

    fn resolve_import(&mut self, segs: &[String], span: Span, from: &[String]) -> ImportTarget {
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
        let mut p = self.root.clone();
        for s in &segs[..segs.len() - 1] {
            p.push(s);
        }
        p.push(format!("{}.levy", segs[segs.len() - 1]));
        if !p.exists() {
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
                        p.display()
                    ),
                    span,
                )
                .note(format!("import path: {}", chain)),
            );
            return ImportTarget::Missing;
        }
        let key = p.to_string_lossy().into_owned();
        let mut mpath = from.to_vec();
        mpath.extend(segs.iter().cloned());
        let chain = format!("{}{}", from.join("::"), {
            if from.is_empty() { segs.join("::") } else { format!(" -> {}", segs.join("::")) }
        });
        match self.load_file(&key, &p, Some(segs.to_vec()), Some(span), Some(chain)) {
            Some(idx) => ImportTarget::Module(idx),
            None => ImportTarget::Missing,
        }
    }
}
