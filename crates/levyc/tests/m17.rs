use levy_diag::{render_all, SourceMap, SPEC_DIAGNOSTICS};
use levy_lexer::{lex, TokenKind};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn compiler() -> Command {
    Command::new(env!("CARGO_BIN_EXE_levyc"))
}

#[test]
fn section_11_stderr_and_explanations() {
    let base = root().join("tests/diagnostics");
    let manifest = fs::read_to_string(base.join("section11.txt")).unwrap();
    let spec = fs::read_to_string(root().join("spec/LEVY_SPEC.md")).unwrap();
    assert_eq!(manifest.lines().count(), 20);
    assert_eq!(SPEC_DIAGNOSTICS.len(), 20);
    for (i, line) in manifest.lines().enumerate() {
        let (code, path) = line.split_once(' ').unwrap();
        let (registered, explanation) = SPEC_DIAGNOSTICS[i];
        assert_eq!(code, registered);
        let out = compiler().args(["--explain", code]).output().unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("{code} (§11.{}): {explanation}\n", i + 1)
        );
        let dir = base.join(path);
        let expected = fs::read_to_string(dir.join("expected.diagnostics")).unwrap();
        assert!(expected.starts_with(&format!("error[{code}]:")));
        for text in expected
            .lines()
            .filter(|s| s.starts_with("error[") || s.starts_with("  = "))
        {
            assert!(spec.lines().any(|s| s == text), "{text}");
        }
        for _ in 0..2 {
            let out = compiler()
                .arg("check")
                .arg(dir.join("input.levy"))
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1));
            assert_eq!(String::from_utf8(out.stderr).unwrap(), expected, "{code}");
        }
    }
    assert!(!compiler()
        .args(["--explain", "E9999"])
        .output()
        .unwrap()
        .status
        .success());
}

fn recover(src: &str) -> String {
    let mut sm = SourceMap::new();
    let id = sm.add_file("bad.levy", src);
    let src = &sm.file(id).unwrap().src;
    let lexed = lex(id, src);
    assert_eq!(lexed.tokens.last().unwrap().kind, TokenKind::Eof);
    let parsed = levy_parser::parse(id, src, &lexed.tokens);
    let mut diags = lexed.diagnostics;
    diags.extend(parsed.diagnostics);
    for span in lexed
        .tokens
        .iter()
        .map(|t| t.span)
        .chain(diags.iter().map(|d| d.span))
    {
        assert!(
            src.get(span.start as usize..span.end as usize).is_some(),
            "{src:?} {span:?}"
        );
    }
    render_all(&diags, &sm)
}

#[test]
fn malformed_inputs_recover_deterministically() {
    let bad = recover("\u{feff}fn bad() { let x = ; }\r\nfn later() { let y = ; }");
    assert!(
        bad.contains("bad.levy:1:") && bad.contains("bad.levy:2:"),
        "{bad}"
    );
    for s in [
        r#""\x💧""#,
        r#""\é""#,
        "'\\λ'",
        "/* /*",
        "0x_",
        "\"\"\"\n α",
        "r##\"",
        "\"\\u{d800}\"",
    ] {
        assert!(recover(&format!("fn main() {{ let x = {s}; }}")).contains("error[L"));
    }
    let parts = [
        "x", "?", "λ", "💧", "'", "\"", "\\", "/*", "*/", "{", "}", "(", ")", "[", "]", ",", "=>",
        "::", "..", "\n", "\0", "match ", "let ", "fn ", "0x", "=", "1e+", ";", "|", "&",
    ];
    let mut seed = 17u32;
    for _ in 0..2048 {
        let mut src = String::from("fn f() { ");
        for _ in 0..32 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            src.push_str(parts[seed as usize % parts.len()]);
        }
        src.push_str(" } fn next() {}");
        assert_eq!(recover(&src), recover(&src), "{src:?}");
    }
}

#[test]
fn deeply_nested_syntax_reports_an_error() {
    for (start, unit) in [
        ("fn f(){", "("),
        ("fn f(){", "!"),
        ("fn f(){", "{"),
        ("fn f(){", "x ?? "),
        ("fn f(){let ", "("),
        ("type T = ", "& "),
        ("fn f(){", "if true {} else "),
    ] {
        let out = recover(&format!("{start}{}", unit.repeat(2048)));
        assert!(out.contains("nesting limit"), "{unit}");
    }
}

#[test]
fn contract_blame_and_exact_stderr() {
    let dir = std::env::temp_dir().join(format!("levy-m17-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for (kind, blame, function, expr, line, src) in [
        ("requires", "caller", "f", "x > 0", 2, "fn f(x: i32)\n requires x > 0\n{}\nfn main() { f(0); }"),
        ("ensures", "callee", "f", "result > 0", 2, "fn f() -> i32\n ensures result > 0\n{ 0 }\nfn main() { let x = f(); }"),
        ("ensures_err", "callee", "f", "false", 3, "enum Fail { Bad }\nfn f() -> i32 ! Fail\n ensures_err _ => false\n{ return Err(Fail.Bad); }\nfn main() { let r = f(); }"),
        ("refinement", "refinement", "f", "p > 0", 2, "type Pos = { x: i32 | x > 0 };\nfn f(p: Pos) -> i32 { p }\nfn main() { let r = f(0); }"),
        ("assert", "assert", "main", "1 == 2", 1, "fn main() { assert 1 == 2; }"),
        ("invariant", "loop", "main", "i > 0", 4, "fn main() {\n var i: i32 = 0;\n while i < 1\n invariant i > 0\n decreases 1 - i\n { i += 1; }\n}"),
        ("decreases", "loop", "main", "1 < old_measure", 5, "fn main() {\n var i: i32 = 0;\n while i < 2\n invariant i >= 0\n decreases 1\n { i += 1; }\n}"),
    ] {
        let path = dir.join(format!("{kind}.levy"));
        fs::write(&path, src).unwrap();
        let out = compiler().arg("check").arg(path).arg("--emit-c").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        fs::write(dir.join("test.c"), out.stdout).unwrap();
        let rt = root().join("runtime");
        let expected = format!("levy: contract violation (mode=full)\n  blame: {blame}\n  check: {kind}\n  function: {function}\n  expr: {expr}\n  location: {kind}.levy:{line}\n");
        for cc in ["gcc", "clang"] {
            let exe = dir.join("test");
            let status = Command::new(cc).current_dir(&dir)
                .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-fsanitize=address,undefined", "-fno-sanitize-recover=all", "-I"])
                .arg(&rt).arg("test.c").arg(rt.join("levy_rt.c")).arg(rt.join("levy_contract.c"))
                .args(["-pthread", "-lm", "-o"]).arg(&exe).status().unwrap();
            assert!(status.success(), "{cc}: {kind}");
            let run = Command::new(exe).current_dir(&dir).output().unwrap();
            assert!(!run.status.success());
            assert_eq!(String::from_utf8(run.stderr).unwrap(), expected, "{cc}: {kind}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
