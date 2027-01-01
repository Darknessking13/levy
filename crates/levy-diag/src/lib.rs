//! Spans, source maps, and diagnostic rendering for Levy.
//!
//! Plain data structures and functions only: no trait-object hierarchies and
//! no lifetimes in the core data types, so this crate maps cleanly to Levy when
//! the compiler is self-hosted.

use std::path::PathBuf;

/// In §11 order (which differs from numeric order). Explanations are also
/// available without a source file through `levyc --explain CODE`.
pub const SPEC_DIAGNOSTICS: &[(&str, &str)] = &[
    ("E0101", "A reference or slice cannot outlive the storage it views. Move the owner to the outer scope."),
    ("E0104", "Finish using all live views before shrinking an array or freeing a pool slot."),
    ("E0107", "Keep views into grow-shrink arrays local, or copy the element into the container."),
    ("E0201", "Cloning non-fixed data requires an explicit copy(value). Borrow it to avoid a copy."),
    ("E0205", "A mutable borrow requires a mutable binding. Use var or borrow with &const."),
    ("E0302", "Operands must agree in width and signedness. Choose a common type and cast explicitly."),
    ("E0401", "Cover every possible value with match arms or add a catch-all arm."),
    ("E0503", "End the scope of non-fixed locals before recursion, or borrow storage from the caller."),
    ("E0601", "Closures and function values can only be passed to compile-time callable parameters."),
    ("E0702", "Every call path to a bail must have an active frame for its target."),
    ("E0801", "A contract can call only pure or spec functions."),
    ("E0802", "Use old(expr) in postconditions only. Snapshots cannot be nested."),
    ("E0805", "Use result in ensures and err in ensures_err. Preconditions can refer to parameters."),
    ("E0803", "A loop with an invariant needs an integer decreases measure."),
    ("E0804", "Use the decidable type-level fragment for predicates and constant array lengths."),
    ("E0806", "A spec function is erased. Use a pure function for runtime calls."),
    ("E0807", "A function with ensures that can exit with an error needs an ensures_err clause."),
    ("E0808", "Pure and spec functions cannot mutate caller-owned data."),
    ("E0810", "Use an integer measure that stays non-negative and strictly decreases."),
    ("E0811", "An ensures_err target must match the error type, one of its variants, or _."),
];

/// Index of a source file in a [`SourceMap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(pub u32);

impl SourceId {
    pub const DUMMY: SourceId = SourceId(u32::MAX);
}

/// Half-open byte range in a normalized source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    pub source: SourceId,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(source: SourceId, start: u32, end: u32) -> Span {
        Span {
            source,
            start,
            end: end.max(start),
        }
    }

    pub fn dummy() -> Span {
        Span {
            source: SourceId::DUMMY,
            start: 0,
            end: 0,
        }
    }

    /// Smallest span covering both `self` and `other` (must be same source).
    pub fn merge(self, other: Span) -> Span {
        if self.source == SourceId::DUMMY {
            return other;
        }
        if other.source == SourceId::DUMMY {
            return self;
        }
        Span {
            source: self.source,
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    pub fn is_dummy(self) -> bool {
        self.source == SourceId::DUMMY
    }
}

/// One normalized source file.
#[derive(Clone, Debug)]
pub struct SourceFile {
    pub name: String,
    pub path: Option<PathBuf>,
    /// Normalized text: BOM stripped, CRLF and lone CR converted to LF.
    pub src: String,
    line_starts: Vec<u32>,
}

impl SourceFile {
    fn boundary(&self, offset: u32) -> usize {
        let mut i = (offset as usize).min(self.src.len());
        while !self.src.is_char_boundary(i) {
            i -= 1;
        }
        i
    }
    fn new(name: String, path: Option<PathBuf>, src: String) -> SourceFile {
        let mut line_starts = vec![0u32];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push((i + 1) as u32);
            }
        }
        SourceFile {
            name,
            path,
            src,
            line_starts,
        }
    }

    /// 1-based (line, column) for a byte offset. Columns count Unicode
    /// scalar values from the start of the line.
    pub fn line_col(&self, offset: u32) -> (u32, u32) {
        let off = self.boundary(offset) as u32;
        let line_idx = match self.line_starts.binary_search(&off) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx];
        let prefix = &self.src[line_start as usize..off as usize];
        let col = prefix.chars().count() as u32 + 1;
        (line_idx as u32 + 1, col)
    }

    pub fn line_start(&self, line: u32) -> Option<u32> {
        if line == 0 {
            return None;
        }
        self.line_starts.get((line - 1) as usize).copied()
    }

    pub fn line_text(&self, line: u32) -> &str {
        let Some(start) = self.line_start(line) else {
            return "";
        };
        let start = start as usize;
        let rest = &self.src[start..];
        let end = rest.find('\n').unwrap_or(rest.len());
        let line = &rest[..end];
        line.strip_suffix('\r').unwrap_or(line)
    }

    pub fn text(&self, span: Span) -> &str {
        let start = self.boundary(span.start);
        let end = self.boundary(span.end).max(start);
        &self.src[start..end]
    }
}

/// Normalize source text per spec §1: strip a leading UTF-8 BOM and convert
/// CRLF / lone CR to LF. Spans refer to the normalized text.
pub fn normalize_source(raw: &str) -> String {
    let raw = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// Collection of source files addressed by [`SourceId`].
#[derive(Clone, Debug, Default)]
pub struct SourceMap {
    pub files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn new() -> SourceMap {
        SourceMap::default()
    }

    pub fn add_file(&mut self, name: impl Into<String>, raw: &str) -> SourceId {
        let id = SourceId(self.files.len() as u32);
        let norm = normalize_source(raw);
        self.files.push(SourceFile::new(name.into(), None, norm));
        id
    }

    pub fn add_file_with_path(
        &mut self,
        name: impl Into<String>,
        path: PathBuf,
        raw: &str,
    ) -> SourceId {
        let id = SourceId(self.files.len() as u32);
        let norm = normalize_source(raw);
        self.files
            .push(SourceFile::new(name.into(), Some(path), norm));
        id
    }

    pub fn file(&self, id: SourceId) -> Option<&SourceFile> {
        self.files.get(id.0 as usize)
    }

    pub fn file_name(&self, id: SourceId) -> &str {
        self.file(id)
            .map(|f| f.name.as_str())
            .unwrap_or("<unknown>")
    }

    pub fn line_col(&self, span: Span) -> (u32, u32) {
        match self.file(span.source) {
            Some(f) => f.line_col(span.start),
            None => (1, 1),
        }
    }

    pub fn line_text(&self, source: SourceId, line: u32) -> &str {
        match self.file(source) {
            Some(f) => f.line_text(line),
            None => "",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Note,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        }
    }
}

/// A labelled source annotation.
#[derive(Clone, Debug)]
pub struct Label {
    pub span: Span,
    pub message: String,
    pub primary: bool,
}

impl Label {
    pub fn primary(span: Span, message: impl Into<String>) -> Label {
        Label {
            span,
            message: message.into(),
            primary: true,
        }
    }
    pub fn secondary(span: Span, message: impl Into<String>) -> Label {
        Label {
            span,
            message: message.into(),
            primary: false,
        }
    }
}

/// Compiler diagnostic. The renderer produces:
///
/// ```text
/// error[E0302]: message
///  --> file.levy:4:15
///   |
/// 4 |     code here
///   |             ^ label
///   |
///   = note: ...
///   = help: ...
/// ```
#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub span: Span,
    pub labels: Vec<Label>,
    /// Additional source to display without underlining it.
    pub context: Vec<Span>,
    pub notes: Vec<String>,
    pub helps: Vec<String>,
}

impl Diagnostic {
    pub fn error(code: impl Into<String>, message: impl Into<String>, span: Span) -> Diagnostic {
        Diagnostic {
            severity: Severity::Error,
            code: code.into(),
            message: message.into(),
            span,
            labels: Vec::new(),
            context: Vec::new(),
            notes: Vec::new(),
            helps: Vec::new(),
        }
    }

    pub fn warning(code: impl Into<String>, message: impl Into<String>, span: Span) -> Diagnostic {
        let mut d = Diagnostic::error(code, message, span);
        d.severity = Severity::Warning;
        d
    }

    /// Error without a primary source span (used for CLI/IO errors).
    pub fn plain(message: impl Into<String>) -> Diagnostic {
        Diagnostic::error("", message, Span::dummy())
    }

    pub fn label(mut self, span: Span, message: impl Into<String>) -> Diagnostic {
        self.labels.push(Label {
            span,
            message: message.into(),
            primary: false,
        });
        self
    }

    pub fn primary_label(mut self, span: Span, message: impl Into<String>) -> Diagnostic {
        self.labels.push(Label {
            span,
            message: message.into(),
            primary: true,
        });
        self
    }

    pub fn context(mut self, span: Span) -> Diagnostic {
        self.context.push(span);
        self
    }

    pub fn note(mut self, message: impl Into<String>) -> Diagnostic {
        self.notes.push(message.into());
        self
    }

    pub fn help(mut self, message: impl Into<String>) -> Diagnostic {
        self.helps.push(message.into());
        self
    }

    pub fn render(&self, sources: &SourceMap) -> String {
        let mut out = String::new();
        let header = if self.code.is_empty() {
            format!("{}: {}", self.severity.as_str(), self.message)
        } else {
            format!(
                "{}[{}]: {}",
                self.severity.as_str(),
                self.code,
                self.message
            )
        };
        out.push_str(&header);
        out.push('\n');

        let main_span = self
            .labels
            .iter()
            .find(|l| l.primary)
            .map(|l| l.span)
            .unwrap_or(self.span);
        let mut files = vec![main_span];
        for label in &self.labels {
            if !files.iter().any(|s| s.source == label.span.source) {
                files.push(label.span);
            }
        }
        for location in files {
            let Some(file) = sources.file(location.source) else {
                continue;
            };
            let (line, col) = sources.line_col(location);
            out.push_str(&format!(
                " {} {}:{}:{}\n",
                if location.source == main_span.source {
                    "-->"
                } else {
                    ":::"
                },
                file.name,
                line,
                col
            ));

            // Columns count Unicode scalars. Compute the exclusive end directly:
            // subtracting a byte could point inside a multi-byte scalar.
            let mut annots = Vec::new();
            for lbl in &self.labels {
                if lbl.span.source != location.source {
                    continue;
                }
                let (l1, c1) = sources.line_col(lbl.span);
                let (l2, c2) = file.line_col(lbl.span.end);
                let end = if l1 == l2 { c2.max(c1 + 1) } else { c1 + 1 };
                annots.push((l1, c1, end, lbl.primary, lbl.message.as_str()));
            }
            if annots.is_empty() {
                annots.push((line, col, col + 1, true, ""));
            }
            annots.sort_by_key(|a| (a.0, a.1));

            let mut line_nums: Vec<u32> = annots.iter().map(|a| a.0).collect();
            for span in self.context.iter().filter(|s| s.source == location.source) {
                let first = file.line_col(span.start).0;
                let last = file.line_col(span.end.saturating_sub(1)).0;
                line_nums.extend(first..=last);
            }
            line_nums.sort();
            line_nums.dedup();
            // Keep short excerpts continuous; avoid dumping entire functions.
            if line_nums.last().unwrap() - line_nums[0] <= 5 {
                line_nums = (line_nums[0]..=*line_nums.last().unwrap()).collect();
            }
            let max_line = *line_nums.iter().max().unwrap_or(&1);
            let gutter = max_line.to_string().len();

            out.push_str(&format!("{} |\n", " ".repeat(gutter)));
            for ln in line_nums {
                let text = file.line_text(ln);
                out.push_str(&format!("{:>width$} | {}\n", ln, text, width = gutter));
                let prefix = format!("{} | ", " ".repeat(gutter));
                let pad = |start: u32, end: u32| -> String {
                    text.chars()
                        .skip((start - 1) as usize)
                        .take((end - start) as usize)
                        .map(|ch| if ch == '\t' { '\t' } else { ' ' })
                        .collect()
                };
                let mut row: Vec<_> = annots.iter().filter(|a| a.0 == ln).collect();
                while !row.is_empty() {
                    let count = row
                        .windows(2)
                        .position(|w| w[0].2 > w[1].1)
                        .map_or(row.len(), |i| i + 1);
                    let group = &row[..count];
                    out.push_str(&prefix);
                    let mut col = 1;
                    for &&(_, start, end, primary, _) in group {
                        out.push_str(&pad(col, start));
                        out.push_str(
                            &if primary { "^" } else { "-" }.repeat((end - start) as usize),
                        );
                        col = end;
                    }
                    let message = group[count - 1].4;
                    if !message.is_empty() {
                        out.push(' ');
                        out.push_str(message);
                    }
                    out.push('\n');
                    for &&(_, start, _, _, msg) in group[..count - 1].iter().rev() {
                        if msg.is_empty() {
                            continue;
                        }
                        let indent = pad(1, start);
                        out.push_str(&format!("{prefix}{indent}|\n{prefix}{indent}{msg}\n"));
                    }
                    row.drain(..count);
                }
            }
            out.push_str(&format!("{} |\n", " ".repeat(gutter)));
        }

        for n in &self.notes {
            out.push_str(&format!("  = note: {}\n", n));
        }
        for h in &self.helps {
            out.push_str(&format!("  = help: {}\n", h));
        }
        out
    }
}

/// Use source order even when diagnostics came from hash-based analyses.
pub fn render_all(diags: &[Diagnostic], sources: &SourceMap) -> String {
    let mut diags: Vec<_> = diags.iter().collect();
    diags.sort_by_key(|d| (d.span.source, d.span.start, d.span.end, &d.code, &d.message));
    let mut out = String::new();
    for (i, d) in diags.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&d.render(sources));
    }
    out
}

pub fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.severity == Severity::Error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_and_line_col() {
        let mut sm = SourceMap::new();
        let id = sm.add_file("t.levy", "\u{FEFF}let a = 1;\r\nlet b = 2;\r\n");
        let f = sm.file(id).unwrap();
        assert_eq!(f.src, "let a = 1;\nlet b = 2;\n");
        let (l, c) = f.line_col(11);
        assert_eq!((l, c), (2, 1));
        assert_eq!(f.line_text(1), "let a = 1;");
    }

    #[test]
    fn unicode_and_secondary_files() {
        let mut sm = SourceMap::new();
        let a = sm.add_file("a.levy", "\tλé\r\n");
        let b = sm.add_file("b.levy", "β");
        let sp = Span::new(a, 3, 5);
        let d = Diagnostic::error("E0001", "test", sp)
            .label(Span::new(b, 0, 2), "origin")
            .primary_label(sp, "here");
        assert_eq!(sm.file(a).unwrap().line_col(4), (1, 3));
        assert_eq!(d.render(&sm), "error[E0001]: test\n --> a.levy:1:3\n  |\n1 | \tλé\n  | \t ^ here\n  |\n ::: b.levy:1:1\n  |\n1 | β\n  | - origin\n  |\n");
    }

    #[test]
    fn renders_basic_diagnostic() {
        let mut sm = SourceMap::new();
        let id = sm.add_file("app.levy", "let x = 1;\nlet y = x;\n");
        let sp = Span::new(id, 11, 18);
        let d = Diagnostic::error("E0001", "test message", sp)
            .primary_label(sp, "here")
            .note("a note")
            .help("a help");
        let s = d.render(&sm);
        assert!(s.contains("error[E0001]: test message"));
        assert!(s.contains("--> app.levy:2:1"));
        assert!(s.contains("= note: a note"));
        assert!(s.contains("= help: a help"));
    }
}
