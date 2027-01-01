use levy_ast::dump_ast;
use levy_diag::SourceMap;

fn spec_blocks() -> Vec<(usize, String)> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/LEVY_SPEC.md");
    let text = std::fs::read_to_string(path).expect("read spec");
    let mut blocks = Vec::new();
    let mut in_block = false;
    let mut cur = String::new();
    let mut start_line = 0;
    for (i, line) in text.lines().enumerate() {
        if !in_block {
            if line.trim() == "```levy" {
                in_block = true;
                cur.clear();
                start_line = i + 1;
            }
        } else if line.trim() == "```" {
            blocks.push((start_line, std::mem::take(&mut cur)));
            in_block = false;
        } else {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    blocks
}

/// The five §8 API listings are informative signatures, not complete Levy
/// programs (they use variadic pseudo-parameters, generic signatures without
/// bodies/semicolons, and inline comments). All other ```levy blocks in the
/// spec must parse cleanly with our parser.
fn is_known_section8_listing(block: &str) -> bool {
    block.contains("args...")
        || block.contains("assert <cond: bool>;")
        || block.contains("pub fn len(s: [:]const u8) -> i64")
        || block.contains("// Built-in Array/Slice Methods")
        || block.contains("pub enum IoErr")
        || block.contains("pub fn hardware_threads() -> i64")
}

/// The §9.5 lowering snippet has two top-level statements (`let e = ...;`
/// followed by `pool[h].hp -= 10;`), which is not a valid `Program` per the
/// grammar (top level accepts declarations only).
fn is_known_non_program_snippet(block: &str) -> bool {
    block.contains("pool[h].hp -= 10;")
}

#[test]
fn every_spec_levy_block_parses() {
    let blocks = spec_blocks();
    assert!(blocks.len() >= 25, "expected spec code blocks, found {}", blocks.len());
    let mut failures = Vec::new();
    let mut parsed = 0usize;
    for (line, src) in &blocks {
        if is_known_section8_listing(src) || is_known_non_program_snippet(src) {
            continue;
        }
        let mut sm = SourceMap::new();
        let id = sm.add_file(format!("spec.md:{}", line), src);
        let norm = &sm.file(id).unwrap().src;
        let lexed = levy_lexer::lex(id, norm);
        let res = levy_parser::parse(id, norm, &lexed.tokens);
        let mut diags = lexed.diagnostics.clone();
        diags.extend(res.diagnostics);
        if diags.is_empty() {
            parsed += 1;
            let _ = dump_ast(&res.ast);
        } else {
            let mut msg = format!("block at spec line {} failed:\n", line);
            for d in &diags {
                msg.push_str(&d.render(&sm));
            }
            failures.push(msg);
        }
    }
    if !failures.is_empty() {
        panic!("{} spec blocks failed to parse:\n\n{}", failures.len(), failures.join("\n"));
    }
    assert!(parsed >= 25, "expected >=26 parsed spec blocks, got {}", parsed);
}

#[test]
fn examples_and_std_parse() {
    let root = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    for dir in ["examples", "std"] {
        let mut pending = vec![root.join(dir)];
        let mut parsed = 0;
        while let Some(p) = pending.pop() {
            if p.is_dir() {
                for entry in std::fs::read_dir(&p).unwrap() {
                    pending.push(entry.unwrap().path());
                }
                continue;
            }
            if p.extension().and_then(|s| s.to_str()) != Some("levy") {
                continue;
            }
            let src = std::fs::read_to_string(&p).unwrap();
            let mut sm = SourceMap::new();
            let id = sm.add_file(p.display().to_string(), &src);
            let norm = &sm.file(id).unwrap().src;
            let lexed = levy_lexer::lex(id, norm);
            let res = levy_parser::parse(id, norm, &lexed.tokens);
            let mut diags = lexed.diagnostics;
            diags.extend(res.diagnostics);
            assert!(diags.is_empty(), "{} failed to parse:\n{}", p.display(), levy_diag::render_all(&diags, &sm));
            parsed += 1;
        }
        assert!(parsed > 0, "no Levy sources found under {dir}/");
    }
}
