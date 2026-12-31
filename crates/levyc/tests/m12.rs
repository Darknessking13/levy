//! M12: exercise the same semantic pipeline in all three runtime modes.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn invoke(command: &str, path: &Path, mode: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_levyc"))
        .current_dir(root())
        .arg(command).arg(path).arg(format!("--contracts={mode}"))
        .output().unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let dir = root().join(format!("target/m12-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn fragment_snapshot() {
    let dir = root().join("tests/sema/m12_fragment");
    let checked = levy_sema::analyze(&dir.join("input.levy"), &mut levy_diag::SourceMap::new());
    assert!(!checked.has_errors(), "{:?}", checked.diagnostics);
    let mut snapshot = String::new();
    for r in &checked.fragment_results {
        let src = &checked.modules[r.module].source_text;
        let expr = &src[r.span.start as usize..r.span.end as usize];
        snapshot.push_str(&format!("{}: {} = {}\n", r.kind, expr, r.value));
    }
    assert_eq!(snapshot, std::fs::read_to_string(dir.join("expected.fragment")).unwrap());
}

#[test]
fn diagnostics_in_all_modes() {
    let dir = root().join("tests/diagnostics/m12_fragment");
    let expected = std::fs::read(dir.join("expected.diagnostics")).unwrap();
    for mode in ["off", "requires", "full"] {
        let out = invoke("check", &dir.join("input.levy"), mode);
        assert!(!out.status.success());
        assert_eq!(out.stderr, expected);
    }
}

#[test]
fn invalid_type_expressions() {
    let dir = scratch("reject");
    let path = dir.join("input.levy");
    for src in [
        "type A = [i32; 3 / 0];",
        "type A = [i32; true];",
        "const N:i32=2; fn f(){var N:i32=2;let a:[i32;N]=[1,2];}",
        "type A = [i32; forall i in 0..3 : true];",
        "type A = [i32; 2147483647 + 1];",
        "type A = { a: [i32; 2] | a[0] > 0 };",
        "type A = { a: i32 | a as i64 > 0 };",
        "type A = { a: i32 | a % a == 0 };",
        "type A = { a: f32 | a == a };",
        "struct S { len: i32 } type A = { a: S | a.len > 0 };",
        "pure fn f(n:i32)->bool { return g(n); } pure fn g(n:i32)->bool { return f(n); } type A={x:i32 | f(x)};",
        "pure fn f(n:i32)->i32 { return f(n); } type A = [u8; f(1)];",
        "fn f(n:i32)->i32 { return n; } type A = [u8; f(1)];",
        "type A[const N: i32] = [i32; N - 2]; type B = A[const 1];",
        "fn f[const N:i32](x:{v:i32 | v/N>0}) {} fn g(){ f.[const 0](2); }",
        "fn f[const N:i32](a:[i32;N-2]) {} fn g(){ f.[const 1]([]); }",
        "fn f[const N:usize]() {} fn g(n:usize){ f.[const n](); }",
        "fn f[const N:u8]() {} fn g(){ f.[const 256](); }",
    ] {
        std::fs::write(&path, format!("{src}\nfn main() {{}}\n")).unwrap();
        let out = invoke("check", &path, "off");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains("error[E0804]"), "{src}: {err}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn boundary_mode_matrix() {
    let dir = scratch("bounds");
    let path = dir.join("input.levy");
    let prelude = r#"type Pos = { x: i32 | x > 0 };
type Small = { n: Pos | n < 5 };
type Alias = Small;
type Below[const N:i32] = { x:i32 | x < N };
fn limit[const N:i32](v:Below[const N]) {}
struct Box { value: Alias }
fn bad() -> Alias { return 0; }
fn enter(a: Pos, b: Pos) requires false {}
fn smaller(n: i32, k: { x: i32 | x < n }) {}
"#;
    for (body, expr, function, param) in [
        ("let v: Alias = 0;", "v > 0", "main", false),
        ("let _: Alias = 0;", "_ > 0", "main", false),
        ("limit.[const 3](4);", "v < N", "limit", true),
        ("let a: [Alias; 2] = [0; 2];", "element > 0", "main", false),
        ("const v: Alias = 5;", "v < 5", "main", false),
        ("var v: Alias = 0;", "v > 0", "main", false),
        ("var v: Alias = 1; v = 5;", "v < 5", "main", false),
        ("var v: Alias = 1; v -= 1;", "v > 0", "main", false),
        ("let b = Box { value: 0 };", "value > 0", "main", false),
        ("var b = Box { value: 1 }; b.value += 4;", "b.value < 5", "main", false),
        ("let a: [Alias; 2] = [1, 0];", "element > 0", "main", false),
        ("let v = bad();", "result > 0", "bad", false),
        ("enter(0, 0);", "a > 0", "enter", true),
        ("enter(1, 0);", "b > 0", "enter", true),
        ("smaller(3, 4);", "k < n", "smaller", true),
    ] {
        std::fs::write(&path, format!("{prelude}fn main() {{ {body} }}\n")).unwrap();
        for mode in ["off", "requires", "full"] {
            let out = invoke("run", &path, mode);
            let err = String::from_utf8_lossy(&out.stderr);
            let abort = mode == "full" || (mode == "requires" && param);
            assert_eq!(out.status.success(), !abort, "{body} {mode}: {err}");
            if abort {
                let expected = format!("levy: contract violation (mode={mode})\n  blame: refinement\n  check: refinement\n  function: {function}\n  expr: {expr}\n  location: input.levy:");
                assert!(err.starts_with(&expected), "{body}: {err}");
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sanitized_refinements() {
    let dir = scratch("sanitize");
    let fixture = root().join("tests/run/m12_refinements");
    let expected = std::fs::read(fixture.join("expected.stdout")).unwrap();
    let rt = root().join("runtime");
    let c = dir.join("program.c");
    let exe = dir.join("program");
    for mode in ["off", "requires", "full"] {
        let out = Command::new(env!("CARGO_BIN_EXE_levyc"))
            .arg("check").arg(fixture.join("input.levy")).arg("--emit-c")
            .arg(format!("--contracts={mode}")).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        std::fs::write(&c, out.stdout).unwrap();
        for cc in ["gcc", "clang"] {
            let build = Command::new(cc)
                .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-fsanitize=address,undefined", "-fno-sanitize-recover=all", "-I"])
                .arg(&rt).arg(&c).arg(rt.join("levy_rt.c")).arg(rt.join("levy_contract.c"))
                .args(["-lm", "-o"]).arg(&exe).output().unwrap();
            assert!(build.status.success(), "{cc} {mode}: {}", String::from_utf8_lossy(&build.stderr));
            let run = Command::new(&exe).output().unwrap();
            assert!(run.status.success(), "{cc} {mode}: {}", String::from_utf8_lossy(&run.stderr));
            assert_eq!(run.stdout, expected);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
