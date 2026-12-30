//! Spans, source maps, and diagnostic rendering for Levy.
//!
//! Plain data structures and functions only: no trait-object hierarchies and
//! no lifetimes in the core data types, so this crate maps cleanly to Levy when
//! the compiler is self-hosted.

use std::path::PathBuf;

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
        Span { source, start, end: end.max(start) }
    }

    pub fn dummy() -> Span {
        Span { source: SourceId::DUMMY, start: 0, end: 0 }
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
    fn new(name: String, path: Option<PathBuf>, src: String) -> SourceFile {
        let mut line_starts = vec![0u32];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push((i + 1) as u32);
            }
        }
        SourceFile { name, path, src, line_starts }
    }

    /// 1-based (line, column) for a byte offset. Columns count Unicode
    /// scalar values from the start of the line.
    pub fn line_col(&self, offset: u32) -> (u32, u32) {
        let off = (offset as usize).min(self.src.len()) as u32;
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
        let Some(start) = self.line_start(line) else { return "" };
        let start = start as usize;
        let rest = &self.src[start..];
        let end = rest.find('\n').unwrap_or(rest.len());
        let line = &rest[..end];
        line.strip_suffix('\r').unwrap_or(line)
    }

    pub fn text(&self, span: Span) -> &str {
        let start = (span.start as usize).min(self.src.len());
        let end = (span.end as usize).min(self.src.len()).max(start);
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
        self.files.push(SourceFile::new(name.into(), Some(path), norm));
        id
    }

    pub fn file(&self, id: SourceId) -> Option<&SourceFile> {
        self.files.get(id.0 as usize)
    }

    pub fn file_name(&self, id: SourceId) -> &str {
        self.file(id).map(|f| f.name.as_str()).unwrap_or("<unknown>")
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
        Label { span, message: message.into(), primary: true }
    }
    pub fn secondary(span: Span, message: impl Into<String>) -> Label {
        Label { span, message: message.into(), primary: false }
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
        self.labels.push(Label { span, message: message.into(), primary: false });
        self
    }

    pub fn primary_label(mut self, span: Span, message: impl Into<String>) -> Diagnostic {
        self.labels.push(Label { span, message: message.into(), primary: true });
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
            format!("{}[{}]: {}", self.severity.as_str(), self.code, self.message)
        };
        out.push_str(&header);
        out.push('\n');

        let main_span = self
            .labels
            .iter()
            .find(|l| l.primary)
            .map(|l| l.span)
            .unwrap_or(self.span);
        let show_loc = !main_span.is_dummy() && sources.file(main_span.source).is_some();
        let mut used_spans: Vec<Span> = Vec::new();
        if show_loc {
            used_spans.push(main_span);
            for lbl in &self.labels {
                if !lbl.span.is_dummy() && lbl.span.source == main_span.source {
                    used_spans.push(lbl.span);
                }
            }
            let (line, col) = sources.line_col(main_span);
            out.push_str(&format!(
                " --> {}:{}:{}\n",
                sources.file_name(main_span.source),
                line,
                col
            ));

            // Collect (line, col_start, col_end, marker, message, primary)
            let mut annots: Vec<(u32, u32, u32, bool, String)> = Vec::new();
            for lbl in &self.labels {
                if lbl.span.is_dummy() || lbl.span.source != main_span.source {
                    continue;
                }
                let (l1, c1) = sources.line_col(lbl.span);
                let end_off = if lbl.span.end > lbl.span.start {
                    lbl.span.end - 1
                } else {
                    lbl.span.start
                };
                let (l2, c2) = sources
                    .file(lbl.span.source)
                    .map(|f| f.line_col(end_off))
                    .unwrap_or((1, 1));
                if l1 == l2 {
                    annots.push((l1, c1, c2 + 1, lbl.primary, lbl.message.clone()));
                } else {
                    annots.push((l1, c1, c1 + 1, lbl.primary, lbl.message.clone()));
                }
            }
            if annots.is_empty() {
                let (l1, c1) = sources.line_col(main_span);
                annots.push((l1, c1, c1 + 1, true, String::new()));
            }
            annots.sort_by_key(|a| (a.0, a.1));

            let mut line_nums: Vec<u32> = annots.iter().map(|a| a.0).collect();
            line_nums.sort();
            line_nums.dedup();
            let max_line = *line_nums.iter().max().unwrap_or(&1);
            let gutter = max_line.to_string().len();

            out.push_str(&format!("{} |\n", " ".repeat(gutter)));
            for ln in line_nums {
                let text = sources.line_text(main_span.source, ln);
                out.push_str(&format!("{:>width$} | {}\n", ln, text, width = gutter));
                for (a_ln, c1, c2, primary, msg) in annots.iter().filter(|a| a.0 == ln) {
                    let _ = a_ln;
                    let pad = c1.saturating_sub(1) as usize;
                    let len = c2.saturating_sub(*c1).max(1) as usize;
                    let marker = if *primary { '^' } else { '-' };
                    let marks: String = std::iter::repeat(marker).take(len).collect();
                    if msg.is_empty() {
                        out.push_str(&format!(
                            "{} | {}{}\n",
                            " ".repeat(gutter),
                            " ".repeat(pad),
                            marks
                        ));
                    } else {
                        out.push_str(&format!(
                            "{} | {}{} {}\n",
                            " ".repeat(gutter),
                            " ".repeat(pad),
                            marks,
                            msg
                        ));
                    }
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

/// Render all diagnostics in order to a single string.
pub fn render_all(diags: &[Diagnostic], sources: &SourceMap) -> String {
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
