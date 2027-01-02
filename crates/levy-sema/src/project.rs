//! The v1 project format is a small, validated subset of TOML. Project
//! discovery and dependency resolution are shared by the driver and loader.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub struct ProjectError {
    pub code: &'static str,
    pub message: String,
}

impl From<String> for ProjectError {
    fn from(message: String) -> Self {
        Self {
            code: "E0905",
            message,
        }
    }
}

impl From<&str> for ProjectError {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}

impl ProjectError {
    fn context(self, context: impl std::fmt::Display) -> Self {
        Self {
            code: self.code,
            message: format!("{context}: {}", self.message),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Debug,
    Release,
}

impl Profile {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "debug" => Ok(Self::Debug),
            "release" => Ok(Self::Release),
            _ => Err("expected profile `debug` or `release`".into()),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Release => "release",
        }
    }
}

#[derive(Default, Debug)]
pub struct Settings {
    pub output: Option<PathBuf>,
    pub contracts: Option<String>,
    pub opt_level: Option<u8>,
}

#[derive(Default, Debug)]
pub struct Manifest {
    pub name: Option<String>,
    pub version: Option<String>,
    pub library: bool,
    pub entry: Option<PathBuf>,
    pub profile: Option<Profile>,
    pub build: Settings,
    pub debug: Settings,
    pub release: Settings,
    pub workspace_members: Option<Vec<PathBuf>>,
    package_declared: bool,
    dependencies: BTreeMap<String, (PathBuf, usize)>,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(name, "std" | "_")
        && levy_lexer::TokenKind::keyword(name).is_none()
}

// Only consume comments after reading a whole value: '#' and '=' are
// ordinary characters inside paths, including single-quoted literal paths.
struct Line<'a>(&'a str);

impl<'a> Line<'a> {
    fn trim(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\t']);
    }

    fn take(&mut self, s: &str) -> bool {
        self.trim();
        if let Some(rest) = self.0.strip_prefix(s) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, s: &str) -> Result<(), String> {
        if self.take(s) {
            Ok(())
        } else {
            Err(format!("expected `{s}`"))
        }
    }

    fn finish(&mut self) -> Result<(), String> {
        self.trim();
        if self.0.is_empty() || self.0.starts_with('#') {
            Ok(())
        } else {
            Err(format!("unexpected text `{}`", self.0))
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.trim();
        let mut chars = self.0.chars();
        let Some(quote @ ('\'' | '"')) = chars.next() else {
            return Err("expected a quoted string".into());
        };
        let mut value = String::new();
        while let Some(c) = chars.next() {
            if c == quote {
                self.0 = chars.as_str();
                return Ok(value);
            }
            if c == '\\' && quote == '"' {
                value.push(match chars.next() {
                    Some('"') => '"',
                    Some('\\') => '\\',
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some('r') => '\r',
                    Some('b') => '\x08',
                    Some('f') => '\x0c',
                    Some(esc @ ('u' | 'U')) => {
                        let mut v = 0;
                        for _ in 0..if esc == 'u' { 4 } else { 8 } {
                            let hex = chars
                                .next()
                                .and_then(|c| c.to_digit(16))
                                .ok_or("invalid Unicode escape")?;
                            v = v * 16 + hex;
                        }
                        char::from_u32(v).ok_or("invalid Unicode scalar")?
                    }
                    _ => return Err("invalid string escape".into()),
                });
            } else {
                value.push(c);
            }
        }
        Err("unterminated string".into())
    }

    fn path(&mut self) -> Result<PathBuf, String> {
        let value = self.string()?;
        if value.trim().is_empty() || value.chars().any(char::is_control) {
            return Err("expected a nonempty path without control characters".into());
        }
        Ok(value.into())
    }

    fn string_array(&mut self) -> Result<Vec<String>, String> {
        self.expect("[")?;
        let mut values = Vec::new();
        self.trim();
        if self.take("]") {
            return Ok(values);
        }
        loop {
            values.push(self.string()?);
            self.trim();
            if self.take(",") {
                self.trim();
                if self.take("]") {
                    return Ok(values);
                }
            } else if self.take("]") {
                return Ok(values);
            } else {
                return Err("expected `,` or `]` in string array".into());
            }
        }
    }
}

impl Manifest {
    fn set(
        &mut self,
        section: &str,
        key: &str,
        line: &mut Line,
        number: usize,
    ) -> Result<(), ProjectError> {
        match (section, key) {
            ("package", "kind") => {
                self.library = match line.string()?.as_str() {
                    "lib" => true,
                    "bin" => false,
                    _ => return Err("expected package kind `bin` or `lib`".into()),
                }
            }
            ("package", "name") => {
                let name = line.string()?;
                if !valid_name(&name) {
                    return Err(
                        "package name must contain only ASCII letters, digits, '-' and '_'".into(),
                    );
                }
                self.name = Some(name);
            }
            ("package", "version") => {
                let version = line.string()?;
                let valid = |n: &str| {
                    !n.is_empty()
                        && n.bytes().all(|b| b.is_ascii_digit())
                        && (n == "0" || !n.starts_with('0'))
                };
                if version.split('.').count() != 3 || !version.split('.').all(valid) {
                    return Err("expected version `MAJOR.MINOR.PATCH`".into());
                }
                self.version = Some(version);
            }
            ("package", "entry") | ("build", "entry") => {
                let path = line.path()?;
                if path.extension().and_then(|s| s.to_str()) != Some("levy") {
                    return Err("entry must name a .levy file".into());
                }
                if self.entry.replace(path).is_some() {
                    return Err("duplicate entry".into());
                }
            }
            ("build", "profile") => self.profile = Some(Profile::parse(&line.string()?)?),
            ("workspace", "members") => {
                let values = line.string_array()?;
                let mut members = Vec::with_capacity(values.len());
                for value in values {
                    if value.trim().is_empty() || value.chars().any(char::is_control) {
                        return Err(
                            "workspace members must be nonempty paths without control characters"
                                .into(),
                        );
                    }
                    members.push(PathBuf::from(value));
                }
                self.workspace_members = Some(members);
            }
            ("dependencies", alias) => {
                if !identifier(alias) {
                    return Err(format!("invalid or reserved dependency alias `{alias}`").into());
                }
                let inline = line.take("{");
                if inline {
                    line.expect("path")?;
                    line.expect("=")?;
                }
                let path = line.path()?;
                if inline {
                    line.expect("}")?;
                }
                self.dependencies.insert(alias.to_string(), (path, number));
            }
            _ => {
                let settings = match section {
                    "build" => &mut self.build,
                    "profile.debug" => &mut self.debug,
                    "profile.release" => &mut self.release,
                    _ => return Err(format!("unknown key `{key}` in [{section}]").into()),
                };
                match key {
                    "output" => {
                        let path = line.path()?;
                        if path.file_name().is_none()
                            || path
                                .components()
                                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
                            || matches!(
                                path.extension().and_then(|e| e.to_str()),
                                Some("levy" | "toml")
                            )
                        {
                            return Err(
                                "output must be a project-relative binary path without `..`".into(),
                            );
                        }
                        settings.output = Some(path);
                    }
                    "contracts" => {
                        let value = line.string()?;
                        match value.as_str() {
                            "off" | "requires" | "full" => settings.contracts = Some(value),
                            "prove" => {
                                return Err(ProjectError {
                                    code: "E0809",
                                    message: "contract mode `prove` requires the v2 verifier"
                                        .into(),
                                })
                            }
                            _ => {
                                return Err("expected contracts `off`, `requires` or `full`".into())
                            }
                        }
                    }
                    "opt-level" => {
                        line.trim();
                        let Some(digit @ b'0'..=b'3') = line.0.bytes().next() else {
                            return Err("expected integer opt-level 0 through 3".into());
                        };
                        line.0 = &line.0[1..];
                        settings.opt_level = Some(digit - b'0');
                    }
                    _ => return Err(format!("unknown key `{key}` in [{section}]").into()),
                }
            }
        }
        Ok(())
    }

    fn parse(path: &Path, text: &str) -> Result<Self, ProjectError> {
        let mut result = Self::default();
        let mut section = "";
        let mut tables = HashSet::new();
        let mut keys = HashSet::new();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for (i, raw) in text.lines().enumerate() {
            let number = i + 1;
            let mut parse_line = || -> Result<(), ProjectError> {
                if raw.chars().any(|c| c.is_ascii_control() && c != '\t') {
                    return Err("unexpected control character".into());
                }
                let mut line = Line(raw);
                line.trim();
                if line.0.is_empty() || line.0.starts_with('#') {
                    return Ok(());
                }
                if line.take("[") {
                    let (table, rest) = line.0.split_once(']').ok_or("expected `]`")?;
                    section = table.trim_matches([' ', '\t']);
                    if !matches!(
                        section,
                        "package"
                            | "build"
                            | "profile.debug"
                            | "profile.release"
                            | "dependencies"
                            | "workspace"
                    ) {
                        return Err(format!("unknown table `[{section}]`").into());
                    }
                    if !tables.insert(section) {
                        return Err(format!("duplicate table `[{section}]`").into());
                    }
                    if section == "package" {
                        result.package_declared = true;
                    }
                    line.0 = rest;
                } else {
                    let (key, rest) = line.0.split_once('=').ok_or("expected `key = value`")?;
                    let key = key.trim_end_matches([' ', '\t']);
                    if section.is_empty() {
                        return Err("expected a table such as `[package]` before keys".into());
                    }
                    if !keys.insert((section, key)) {
                        return Err(format!("duplicate key `{key}`").into());
                    }
                    line.0 = rest;
                    result.set(section, key, &mut line, number)?;
                }
                Ok(line.finish()?)
            };
            parse_line().map_err(|e| e.context(format_args!("{}:{number}", path.display())))?;
        }
        if tables.contains("workspace") && result.workspace_members.is_none() {
            return Err(
                ProjectError::from("workspace table requires `members = [...]`")
                    .context(format_args!("{}", path.display())),
            );
        }
        Ok(result)
    }

    pub fn load(path: &Path) -> Result<Self, ProjectError> {
        let text = fs::read_to_string(path)
            .map_err(|e| ProjectError::from(format!("{}: {e}", path.display())))?;
        Self::parse(path, &text)
    }

    pub fn is_workspace(&self) -> bool {
        self.workspace_members.is_some()
    }

    pub fn is_virtual_workspace(&self) -> bool {
        self.workspace_members.is_some() && !self.package_declared
    }
}

#[derive(Debug)]
pub struct Package {
    pub root: PathBuf,
    pub manifest: Option<Manifest>,
    pub(crate) dependencies: BTreeMap<String, Dependency>,
}

impl Package {
    pub fn entry(&self) -> PathBuf {
        if let Some(entry) = self.manifest.as_ref().and_then(|m| m.entry.as_ref()) {
            return self.root.join(entry);
        }
        let candidates: &[&str] = if self.manifest.as_ref().is_some_and(|m| m.library) {
            &["src/lib.levy", "lib.levy"]
        } else {
            &["src/main.levy", "main.levy", "src/lib.levy", "lib.levy"]
        };
        candidates
            .iter()
            .map(|file| self.root.join(file))
            .find(|p| p.is_file())
            .unwrap_or_else(|| self.root.join(candidates[0]))
    }
}

#[derive(Debug)]
pub(crate) struct Dependency {
    pub package: usize,
    pub file: PathBuf,
}

#[derive(Debug)]
pub struct Project {
    pub(crate) packages: Vec<Package>,
}

impl Project {
    pub fn primary(&self) -> &Package {
        &self.packages[0]
    }

    /// Resolve the root once so the CLI and all compiler passes see the same
    /// dependency graph, even when the entry is outside the root directory.
    pub fn discover(entry: Option<&Path>, root: Option<&Path>) -> Result<Self, ProjectError> {
        let dir = if let Some(root) = root {
            root.to_path_buf()
        } else {
            let start = match entry {
                Some(file) => file
                    .canonicalize()
                    .unwrap_or_else(|_| file.to_path_buf())
                    .parent()
                    .filter(|d| !d.as_os_str().is_empty())
                    .unwrap_or(Path::new("."))
                    .to_path_buf(),
                None => std::env::current_dir().map_err(|e| e.to_string())?,
            };
            start
                .ancestors()
                .find(|p| p.join("levy.toml").is_file())
                .unwrap_or(&start)
                .to_path_buf()
        };
        if entry.is_none() && !dir.join("levy.toml").is_file() {
            return Err("no levy.toml found; run `levyc init` or specify a .levy file".into());
        }
        let mut project = Self {
            packages: Vec::new(),
        };
        project.load(&dir, &mut Vec::new())?;
        if project.packages[0]
            .manifest
            .as_ref()
            .is_some_and(Manifest::is_virtual_workspace)
        {
            return Err(
                "workspace root has no `[package]`; run `levyc test` or select a package".into(),
            );
        }
        Ok(project)
    }

    fn load(&mut self, dir: &Path, stack: &mut Vec<PathBuf>) -> Result<usize, ProjectError> {
        let root = dir
            .canonicalize()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        if !root.is_dir() {
            return Err(format!("{} is not a project directory", root.display()).into());
        }
        if stack.contains(&root) {
            return Err(format!("cyclic dependency on `{}`", root.display()).into());
        }
        if let Some(id) = self.packages.iter().position(|p| p.root == root) {
            return Ok(id);
        }
        if stack.len() >= 64 {
            return Err("dependency nesting limit exceeded".into());
        }
        let path = root.join("levy.toml");
        let manifest = match fs::read_to_string(&path) {
            Ok(text) => Some(Manifest::parse(&path, &text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("{}: {e}", path.display()).into()),
        };
        stack.push(root.clone());
        let id = self.packages.len();
        self.packages.push(Package {
            root: root.clone(),
            manifest: None,
            dependencies: BTreeMap::new(),
        });
        if let Some(config) = &manifest {
            for (alias, (relative, line)) in &config.dependencies {
                let target = root.join(relative);
                let context = |e: ProjectError| {
                    e.context(format_args!(
                        "{}:{line}: dependency `{alias}`",
                        path.display()
                    ))
                };
                let (package, file) = if target.is_file()
                    && target.extension().and_then(|s| s.to_str()) == Some("levy")
                {
                    let parent = target.parent().unwrap();
                    let package = if parent.canonicalize().ok().as_ref() == Some(&root) {
                        id
                    } else {
                        self.load(parent, stack).map_err(context)?
                    };
                    (package, target)
                } else {
                    let package = self.load(&target, stack).map_err(context)?;
                    (package, self.packages[package].entry())
                };
                if !file.is_file() {
                    return Err(context(
                        format!("missing entry `{}`", file.display()).into(),
                    ));
                }
                self.packages[id]
                    .dependencies
                    .insert(alias.clone(), Dependency { package, file });
            }
        }
        self.packages[id].manifest = manifest;
        stack.pop();
        Ok(id)
    }
}

#[derive(Debug)]
pub struct WorkspaceMember {
    pub name: String,
    pub root: PathBuf,
}

#[derive(Debug)]
pub struct Workspace {
    pub root: PathBuf,
    pub members: Vec<WorkspaceMember>,
}

impl Workspace {
    pub fn discover(dir: &Path) -> Result<Self, ProjectError> {
        let root = dir
            .canonicalize()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        if !root.is_dir() {
            return Err(format!("{} is not a workspace directory", root.display()).into());
        }
        let manifest_path = root.join("levy.toml");
        let manifest = Manifest::load(&manifest_path)?;
        let Some(patterns) = manifest.workspace_members.as_ref() else {
            return Err(format!("{}: missing [workspace] members", manifest_path.display()).into());
        };
        let mut members = Vec::new();
        let mut seen_paths = HashSet::new();
        let mut seen_names = HashSet::new();
        if manifest.package_declared {
            let name = member_name(&root, &manifest);
            seen_paths.insert(root.clone());
            seen_names.insert(name.clone());
            members.push(WorkspaceMember {
                name,
                root: root.clone(),
            });
        }
        for pattern in patterns {
            for member_root in expand_workspace_pattern(&root, pattern)? {
                let canonical = member_root
                    .canonicalize()
                    .map_err(|e| format!("{}: {e}", member_root.display()))?;
                if !canonical.starts_with(&root) {
                    return Err(format!(
                        "workspace member `{}` is outside workspace root `{}`",
                        pattern.display(),
                        root.display()
                    )
                    .into());
                }
                if !seen_paths.insert(canonical.clone()) {
                    continue;
                }
                let member_manifest_path = canonical.join("levy.toml");
                let manifest = Manifest::load(&member_manifest_path)?;
                if manifest.is_workspace() {
                    return Err(format!(
                        "{}: nested workspaces are not supported",
                        member_manifest_path.display()
                    )
                    .into());
                }
                let name = member_name(&canonical, &manifest);
                if !seen_names.insert(name.clone()) {
                    return Err(format!("duplicate workspace package name `{name}`").into());
                }
                members.push(WorkspaceMember {
                    name,
                    root: canonical,
                });
            }
        }
        Ok(Self { root, members })
    }
}

fn member_name(root: &Path, manifest: &Manifest) -> String {
    manifest.name.clone().unwrap_or_else(|| {
        root.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| valid_name(name))
            .unwrap_or_else(|| "app".into())
    })
}

fn expand_workspace_pattern(root: &Path, pattern: &Path) -> Result<Vec<PathBuf>, ProjectError> {
    if pattern.as_os_str().is_empty() {
        return Err("workspace member path cannot be empty".into());
    }
    let mut parts = Vec::new();
    for component in pattern.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "workspace member `{}` must be relative to the workspace root",
                    pattern.display()
                )
                .into())
            }
        }
    }
    let has_glob = parts
        .iter()
        .any(|part| part.contains('*') || part.contains('?'));
    let mut matches = Vec::new();
    expand_workspace_parts(root, &parts, &mut matches);
    matches.sort();
    matches.dedup();
    if matches.is_empty() {
        if has_glob {
            return Err(format!(
                "workspace member pattern `{}` matched no packages",
                pattern.display()
            )
            .into());
        }
        return Err(format!(
            "workspace member `{}` not found (expected `{}`)",
            pattern.display(),
            root.join(pattern).join("levy.toml").display()
        )
        .into());
    }
    Ok(matches)
}

fn expand_workspace_parts(dir: &Path, parts: &[String], out: &mut Vec<PathBuf>) {
    let Some((first, rest)) = parts.split_first() else {
        if dir.join("levy.toml").is_file() {
            out.push(dir.to_path_buf());
        }
        return;
    };
    if first.contains('*') || first.contains('?') {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut paths = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        paths.sort();
        for path in paths {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if wildcard_match(first, name) {
                expand_workspace_parts(&path, rest, out);
            }
        }
    } else {
        let next = dir.join(first);
        if next.is_dir() {
            expand_workspace_parts(&next, rest, out);
        }
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.chars().collect::<Vec<_>>();
    let text = text.chars().collect::<Vec<_>>();
    let (mut p, mut t) = (0, 0);
    let mut star = None;
    let mut mark = 0;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            mark = t;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}
