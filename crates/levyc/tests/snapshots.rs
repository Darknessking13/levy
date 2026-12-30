//! Fixture-driven snapshot and end-to-end tests for the compiler pipeline.
//! Each fixture is a directory containing `input.levy` plus expected stage
//! outputs (`expected.tokens`, `expected.ast`, `expected.ir`,
//! `expected.diagnostics`, `expected.stdout`, `expected.stderr`).

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn levyc() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_levyc"));
    c.current_dir(root());
    c
}

fn fixture(rel: &str) -> PathBuf {
    root().join(rel)
}

fn run_emit(rel: &str, flag: &str) -> (String, String, bool) {
    let input = format!("{}/input.levy", rel);
    let out = levyc().arg("check").arg(&input).arg(flag).output().unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.success(),
    )
}

#[test]
fn lexer_token_snapshot() {
    let rel = "tests/lexer/basic";
    let (stdout, err, ok) = run_emit(rel, "--emit-tokens");
    assert!(ok, "stderr: {}", err);
    let expected = std::fs::read_to_string(fixture(rel).join("expected.tokens")).unwrap();
    assert_eq!(stdout, expected);
}

#[test]
fn parser_ast_snapshot() {
    let rel = "tests/parser/hello";
    let (stdout, err, ok) = run_emit(rel, "--emit-ast");
    assert!(ok, "stderr: {}", err);
    let expected = std::fs::read_to_string(fixture(rel).join("expected.ast")).unwrap();
    assert_eq!(stdout, expected);
}

#[test]
fn codegen_ir_snapshot() {
    let rel = "tests/codegen/hello";
    let (stdout, err, ok) = run_emit(rel, "--emit-ir");
    assert!(ok, "stderr: {}", err);
    let expected = std::fs::read_to_string(fixture(rel).join("expected.ir")).unwrap();
    assert_eq!(stdout, expected);
    let out = levyc().arg("build").arg(format!("{}/input.levy", rel))
        .arg("-o").arg("/tmp/opencode/levy-test-hello")
        .output().unwrap();
    assert!(out.status.success(), "build failed: {}", String::from_utf8_lossy(&out.stderr));
    let bin = Command::new("/tmp/opencode/levy-test-hello").output().unwrap();
    assert!(bin.status.success());
    assert_eq!(String::from_utf8_lossy(&bin.stdout), "hello, Levy!\n");
}

fn check_diagnostic_snapshot(rel: &str) {
    let input = format!("{}/input.levy", rel);
    let out = levyc().arg("check").arg(&input).output().unwrap();
    assert!(!out.status.success(), "expected failure for {}", rel);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let expected =
        std::fs::read_to_string(fixture(rel).join("expected.diagnostics")).unwrap();
    assert_eq!(stderr, expected);
}

#[test]
fn sema_mixed_width_diagnostic() {
    check_diagnostic_snapshot("tests/sema/mixed_width");
}

#[test]
fn sema_immutable_borrow_diagnostic() {
    check_diagnostic_snapshot("tests/sema/immutable_borrow");
}

#[test]
fn sema_nonexhaustive_diagnostic() {
    check_diagnostic_snapshot("tests/sema/nonexhaustive");
}

#[test]
fn sema_recursive_value_diagnostic() {
    check_diagnostic_snapshot("tests/diagnostics/recursive_value");
}

#[test]
fn not_implemented_diagnostic() {
    check_diagnostic_snapshot("tests/diagnostics/not_implemented");
}

#[test]
fn m10_escape_closure_diagnostic() {
    check_diagnostic_snapshot("tests/diagnostics/m10_escape_closure");
}

#[test]
fn m10_generic_errors_diagnostic() {
    check_diagnostic_snapshot("tests/diagnostics/m10_generic_errors");
}

#[test]
fn m10_escape_contexts_diagnostic() {
    check_diagnostic_snapshot("tests/diagnostics/m10_escape_contexts");
}

#[test]
fn m10_const_errors_diagnostic() {
    check_diagnostic_snapshot("tests/diagnostics/m10_const_errors");
}

fn run_fixture(rel: &str) -> std::process::Output {
    levyc()
        .arg("run")
        .arg(format!("{}/input.levy", rel))
        .output()
        .unwrap()
}

#[test]
fn run_control_flow_fixture() {
    let rel = "tests/run/control_flow";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_arithmetic_fixture() {
    let rel = "tests/run/arithmetic";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_aggregates_fixture() {
    let rel = "tests/run/aggregates";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m10_generics_fixture() {
    let rel = "tests/run/m10_generics";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m10_const_generics_fixture() {
    let rel = "tests/run/m10_const_generics";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m10_closures_fixture() {
    let rel = "tests/run/m10_closures";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn m10_monomorphized_ir_names() {
    let rel = "tests/run/m10_generics";
    let (stdout, err, ok) = run_emit(rel, "--emit-ir");
    assert!(ok, "stderr: {}", err);
    for needle in [
        "levy_fn_m0_id_i32_",
        "levy_fn_m0_opt_or_i32_",
        "levy_fn_m0_map_i32_i32_fn_i32_i32_",
        "levy_fn_m0_count_down_i32_",
    ] {
        assert!(stdout.contains(needle), "missing monomorphized IR name `{}` in:\n{}", needle, stdout);
    }
}

#[test]
fn m10_sanitized_with_multiple_c_compilers() {
    let rt = root().join("runtime");
    for rel in [
        "tests/run/m10_generics",
        "tests/run/m10_const_generics",
        "tests/run/m10_closures",
    ] {
        let tag = rel.rsplit('/').next().unwrap();
        let out = levyc()
            .arg("check")
            .arg(format!("{}/input.levy", rel))
            .arg("--emit-c")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}: {}", rel, String::from_utf8_lossy(&out.stderr));
        let c_path = format!("/tmp/opencode/levy-test-{}-{}.c", tag, std::process::id());
        std::fs::write(&c_path, &out.stdout).unwrap();
        let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
        let mut ran = 0usize;
        let mut last_err = String::new();
        for cc in ["gcc", "clang"] {
            if Command::new(cc).arg("--version").output().is_err() {
                continue;
            }
            let exe = format!("/tmp/opencode/levy-test-{}-{}-{}", tag, std::process::id(), cc);
            let comp = Command::new(cc)
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-fsanitize=address,undefined",
                    "-fno-sanitize-recover=all",
                    "-I",
                ])
                .arg(&rt)
                .arg(&c_path)
                .arg(rt.join("levy_rt.c"))
                .arg(rt.join("levy_contract.c"))
                .args(["-pthread", "-lm", "-o", &exe])
                .output()
                .unwrap();
            if !comp.status.success() {
                last_err = format!(
                    "{} {} rejected generated C:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&comp.stderr)
                );
                continue;
            }
            let run = Command::new(&exe).output().unwrap();
            if !run.status.success() {
                last_err = format!(
                    "{} {} sanitized run failed:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&run.stderr)
                );
                let _ = std::fs::remove_file(&exe);
                continue;
            }
            assert_eq!(String::from_utf8_lossy(&run.stdout), expected, "{} {}", cc, rel);
            let _ = std::fs::remove_file(&exe);
            ran += 1;
        }
        let _ = std::fs::remove_file(&c_path);
        assert!(ran >= 1, "no C compiler succeeded for {}: {}", rel, last_err);
    }
}

#[test]
fn aggregates_sanitized_with_multiple_c_compilers() {
    let rel = "tests/run/aggregates";
    let out = levyc()
        .arg("check")
        .arg(format!("{}/input.levy", rel))
        .arg("--emit-c")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c_path = format!("/tmp/opencode/levy-test-aggregates-{}.c", std::process::id());
    std::fs::write(&c_path, &out.stdout).unwrap();
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    let rt = root().join("runtime");
    let mut ran = 0usize;
    let mut last_err = String::new();
    for cc in ["gcc", "clang"] {
        let probe = Command::new(cc).arg("--version").output();
        if probe.is_err() {
            continue;
        }
        let exe = format!(
            "/tmp/opencode/levy-test-aggregates-{}-{}",
            std::process::id(),
            cc
        );
        let comp = Command::new(cc)
            .args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-fsanitize=address,undefined",
                "-fno-sanitize-recover=all",
                "-I",
            ])
            .arg(&rt)
            .arg(&c_path)
            .arg(rt.join("levy_rt.c"))
            .arg(rt.join("levy_contract.c"))
            .args(["-lm", "-o", &exe])
            .output()
            .unwrap();
        if !comp.status.success() {
            last_err = format!(
                "{} rejected generated C:\n{}",
                cc,
                String::from_utf8_lossy(&comp.stderr)
            );
            continue;
        }
        let run = Command::new(&exe).output().unwrap();
        if !run.status.success() {
            last_err = format!(
                "{} sanitized run failed:\n{}",
                cc,
                String::from_utf8_lossy(&run.stderr)
            );
            let _ = std::fs::remove_file(&exe);
            continue;
        }
        assert_eq!(String::from_utf8_lossy(&run.stdout), expected);
        let _ = std::fs::remove_file(&exe);
        ran += 1;
    }
    let _ = std::fs::remove_file(&c_path);
    assert!(last_err.is_empty(), "{}", last_err);
    assert!(
        ran >= 2,
        "expected gcc and clang sanitizer builds, only {} compiler(s) available",
        ran
    );
}

#[test]
fn run_debug_overflow_aborts() {
    let rel = "tests/run/overflow";
    let out = run_fixture(rel);
    assert!(!out.status.success(), "overflow should abort in debug builds");
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected);
}

#[test]
fn release_overflow_wraps() {
    let out_file = "/tmp/opencode/levy-test-wrap";
    let input = "tests/run/overflow/input.levy";
    let b = levyc().arg("build").arg(input).arg("-o").arg(out_file)
        .arg("--release").output().unwrap();
    assert!(b.status.success(), "release build failed: {}", String::from_utf8_lossy(&b.stderr));
    let out = Command::new(out_file).output().unwrap();
    assert!(out.status.success(), "release run failed: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "-9223372036854775808\n");
    let _ = std::fs::remove_file(out_file);
}

#[test]
fn generated_c_is_strict_and_readable() {
    let out = levyc()
        .arg("check")
        .arg("examples/01_hello.levy")
        .arg("--emit-c")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c = String::from_utf8_lossy(&out.stdout);
    assert!(c.contains("#line "), "generated C should carry #line directives");
    assert!(c.contains("levy_fn_m0_main"), "expected levy_ mangling");
    assert!(c.contains("int main("), "generated C provides the C main wrapper");
    let path = "/tmp/opencode/levy-test-generated.c";
    std::fs::write(path, c.as_bytes()).unwrap();
    let rt = root().join("runtime");
    let out = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&rt)
        .arg(path)
        .arg(rt.join("levy_rt.c"))
        .arg(rt.join("levy_contract.c"))
        .arg("-o")
        .arg("/tmp/opencode/levy-test-generated")
        .output()
        .unwrap();
    assert!(out.status.success(), "cc rejected generated C:\n{}", String::from_utf8_lossy(&out.stderr));
    let run = Command::new("/tmp/opencode/levy-test-generated").output().unwrap();
    assert!(run.status.success());
    assert_eq!(String::from_utf8_lossy(&run.stdout), "hello, Levy v1!\n");
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file("/tmp/opencode/levy-test-generated");
}

#[test]
fn cli_help_and_errors() {
    let h = levyc().arg("--help").output().unwrap();
    assert!(h.status.success());
    assert!(String::from_utf8_lossy(&h.stdout).contains("usage: levyc"));
    let missing = levyc().arg("check").arg("does_not_exist.levy").output().unwrap();
    assert!(!missing.status.success());
    let bad = levyc().arg("check").arg("--bogus").arg("examples/01_hello.levy").output().unwrap();
    assert!(!bad.status.success());
    let prove = levyc()
        .arg("check")
        .arg("examples/01_hello.levy")
        .arg("--contracts=prove")
        .output()
        .unwrap();
    assert!(!prove.status.success());
    assert_eq!(
        String::from_utf8_lossy(&prove.stderr).trim_end(),
        "error[E0809]: contract mode `prove` requires the v2 verifier"
    );
    let _ = Path::new("");
}


#[test]
fn run_casts_fixture() {
    let rel = "tests/run/casts";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_checked_cast_traps_in_debug() {
    let rel = "tests/run/cast_trap";
    let out = run_fixture(rel);
    assert!(!out.status.success(), "checked cast should trap in debug builds");
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected);
}

#[test]
fn module_root_levy_toml_discovery_and_override() {
    let dir = "/tmp/opencode/levy-root-test";
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(format!("{}/sub", dir)).unwrap();
    std::fs::write(format!("{}/levy.toml", dir), "").unwrap();
    std::fs::write(format!("{}/util.levy", dir), "pub fn answer() -> i32 { 7 }\n").unwrap();
    std::fs::write(
        format!("{}/sub/main.levy", dir),
        "import util;\nimport std::io;\nfn main() { io::println(str(util::answer())); }\n",
    ).unwrap();
    for extra in [Vec::<&str>::new(), vec!["--root", dir]] {
        let mut cmd = levyc();
        cmd.arg("run").arg(format!("{}/sub/main.levy", dir));
        for a in extra { cmd.arg(a); }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "root test failed: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "7\n");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn contract_mode_defaults_by_build() {
    let debug = levyc().arg("check").arg("examples/01_hello.levy").arg("--emit-c").output().unwrap();
    assert!(debug.status.success());
    assert!(String::from_utf8_lossy(&debug.stdout).contains("levy:contracts=full"));
    let release = levyc().arg("check").arg("examples/01_hello.levy").arg("--release").arg("--emit-c").output().unwrap();
    assert!(release.status.success());
    assert!(String::from_utf8_lossy(&release.stdout).contains("levy:contracts=requires"));
}

#[test]
fn codegen_arrays_ir_snapshot() {
    let rel = "tests/codegen/arrays";
    let (stdout, err, ok) = run_emit(rel, "--emit-ir");
    assert!(ok, "stderr: {}", err);
    let expected = std::fs::read_to_string(fixture(rel).join("expected.ir")).unwrap();
    assert_eq!(stdout, expected);
}

#[test]
fn run_arrays_fixture() {
    let rel = "tests/run/arrays";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn arrays_sanitized_with_multiple_c_compilers() {
    let rel = "tests/run/arrays";
    let out = levyc()
        .arg("check")
        .arg(format!("{}/input.levy", rel))
        .arg("--emit-c")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c_path = format!("/tmp/opencode/levy-test-arrays-{}.c", std::process::id());
    std::fs::write(&c_path, &out.stdout).unwrap();
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    let rt = root().join("runtime");
    let mut ran = 0usize;
    let mut last_err = String::new();
    for cc in ["gcc", "clang"] {
        let probe = Command::new(cc).arg("--version").output();
        if probe.is_err() {
            continue;
        }
        let exe = format!(
            "/tmp/opencode/levy-test-arrays-{}-{}",
            std::process::id(),
            cc
        );
        let comp = Command::new(cc)
            .args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-fsanitize=address,undefined",
                "-fno-sanitize-recover=all",
                "-I",
            ])
            .arg(&rt)
            .arg(&c_path)
            .arg(rt.join("levy_rt.c"))
            .arg(rt.join("levy_contract.c"))
            .args(["-lm", "-o", &exe])
            .output()
            .unwrap();
        if !comp.status.success() {
            last_err = format!(
                "{} rejected generated C:\n{}",
                cc,
                String::from_utf8_lossy(&comp.stderr)
            );
            continue;
        }
        let run = Command::new(&exe).output().unwrap();
        if !run.status.success() {
            last_err = format!(
                "{} sanitized run failed:\n{}",
                cc,
                String::from_utf8_lossy(&run.stderr)
            );
            let _ = std::fs::remove_file(&exe);
            continue;
        }
        assert_eq!(String::from_utf8_lossy(&run.stdout), expected);
        let _ = std::fs::remove_file(&exe);
        ran += 1;
    }
    let _ = std::fs::remove_file(&c_path);
    assert!(last_err.is_empty(), "{}", last_err);
    assert!(
        ran >= 2,
        "expected gcc and clang sanitizer builds, only {} compiler(s) available",
        ran
    );
}

#[test]
fn run_bounds_abort_fixture() {
    let rel = "tests/run/bounds";
    let out = run_fixture(rel);
    assert!(!out.status.success(), "out-of-bounds index should abort");
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected);
}

#[test]
fn run_slice_bounds_abort_fixture() {
    let rel = "tests/run/slice_bounds";
    let out = run_fixture(rel);
    assert!(!out.status.success(), "out-of-bounds slice should abort");
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected);
}


#[test]
fn run_dyn_arrays_fixture() {
    let rel = "tests/run/dyn_arrays";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_stack_overflow_abort_fixture() {
    let rel = "tests/run/stack_overflow";
    let out = run_fixture(rel);
    assert!(!out.status.success(), "data stack exhaustion should abort");
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected);
}

#[test]
fn diagnostic_m8_outlives() {
    check_diagnostic_snapshot("tests/diagnostics/m8_outlives");
}

#[test]
fn diagnostic_m8_shrink() {
    check_diagnostic_snapshot("tests/diagnostics/m8_shrink");
}

#[test]
fn diagnostic_m8_store_ref() {
    check_diagnostic_snapshot("tests/diagnostics/m8_store_ref");
}

#[test]
fn diagnostic_m8_implicit_copy() {
    check_diagnostic_snapshot("tests/diagnostics/m8_implicit_copy");
}

#[test]
fn diagnostic_m8_recursive_local() {
    check_diagnostic_snapshot("tests/diagnostics/m8_recursive_local");
}

#[test]
fn dyn_arrays_sanitized_with_multiple_c_compilers() {
    let rel = "tests/run/dyn_arrays";
    let out = levyc()
        .arg("check")
        .arg(format!("{}/input.levy", rel))
        .arg("--emit-c")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c_path = format!("/tmp/opencode/levy-test-dyn-arrays-{}.c", std::process::id());
    std::fs::write(&c_path, &out.stdout).unwrap();
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    let rt = root().join("runtime");
    let mut ran = 0usize;
    let mut last_err = String::new();
    for cc in ["gcc", "clang"] {
        let probe = Command::new(cc).arg("--version").output();
        if probe.is_err() {
            continue;
        }
        let exe = format!(
            "/tmp/opencode/levy-test-dyn-arrays-{}-{}",
            std::process::id(),
            cc
        );
        let comp = Command::new(cc)
            .args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-fsanitize=address,undefined",
                "-fno-sanitize-recover=all",
                "-I",
            ])
            .arg(&rt)
            .arg(&c_path)
            .arg(rt.join("levy_rt.c"))
            .arg(rt.join("levy_contract.c"))
            .args(["-lm", "-o", &exe])
            .output()
            .unwrap();
        if !comp.status.success() {
            last_err = format!(
                "{} rejected generated C:\n{}",
                cc,
                String::from_utf8_lossy(&comp.stderr)
            );
            continue;
        }
        let run = Command::new(&exe).output().unwrap();
        if !run.status.success() {
            last_err = format!(
                "{} sanitized run failed:\n{}",
                cc,
                String::from_utf8_lossy(&run.stderr)
            );
            let _ = std::fs::remove_file(&exe);
            continue;
        }
        assert_eq!(String::from_utf8_lossy(&run.stdout), expected);
        let _ = std::fs::remove_file(&exe);
        ran += 1;
    }
    let _ = std::fs::remove_file(&c_path);
    assert!(last_err.is_empty(), "{}", last_err);
    assert!(
        ran >= 2,
        "expected gcc and clang sanitizer builds, only {} compiler(s) available",
        ran
    );
}

#[test]
fn bce_omits_bounds_check_in_generated_c() {
    let path = format!("/tmp/opencode/levy-bce-c-{}.levy", std::process::id());
    let src_ok = r#"
fn main() {
    let a = [1, 2, 3];
    var total: i32 = 0;
    for i in 0..a.len {
        total += a[i];
    }
    let done = total;
}
"#;
    std::fs::write(&path, src_ok).unwrap();
    let out = levyc().arg("check").arg(&path).arg("--emit-c").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c = String::from_utf8_lossy(&out.stdout);
    assert!(
        !c.contains("levy_bounds_abort"),
        "simple BCE loop should not emit a bounds check:\n{}",
        c
    );
    let src_bad = r#"
fn main() {
    let a = [1, 2, 3];
    for i in 0..a.len + 1 {
        let x = a[i];
    }
    let done = 0;
}
"#;
    std::fs::write(&path, src_bad).unwrap();
    let out = levyc().arg("check").arg(&path).arg("--emit-c").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c = String::from_utf8_lossy(&out.stdout);
    assert!(
        c.contains("levy_bounds_abort"),
        "non-simple bound must retain a bounds check:\n{}",
        c
    );
    let _ = std::fs::remove_file(&path);
}


#[test]
fn run_m9_optionals_errors_fixture() {
    let rel = "tests/run/m9_optionals_errors";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m9_defer_bail_fixture() {
    let rel = "tests/run/m9_defer_bail";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m9_unwrap_err_abort_fixture() {
    let rel = "tests/run/m9_unwrap_err_abort";
    let out = run_fixture(rel);
    assert!(!out.status.success(), "unwrap of Err should abort");
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected);
}

#[test]
fn run_m9_unwrap_null_abort_fixture() {
    let rel = "tests/run/m9_unwrap_null_abort";
    let out = run_fixture(rel);
    assert!(!out.status.success(), "unwrap of null optional should abort");
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected);
}

#[test]
fn diagnostic_m9_uncaught_bail() {
    check_diagnostic_snapshot("tests/diagnostics/m9_uncaught_bail");
}

#[test]
fn diagnostic_m9_defer_jump() {
    check_diagnostic_snapshot("tests/diagnostics/m9_defer_jump");
}

#[test]
fn diagnostic_m9_defer_call() {
    check_diagnostic_snapshot("tests/diagnostics/m9_defer_call");
}

#[test]
fn m9_sanitized_with_multiple_c_compilers() {
    let rt = root().join("runtime");
    for rel in ["tests/run/m9_optionals_errors", "tests/run/m9_defer_bail"] {
        let out = levyc()
            .arg("check")
            .arg(format!("{}/input.levy", rel))
            .arg("--emit-c")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let c_path = format!(
            "/tmp/opencode/levy-test-m9-{}-{}.c",
            std::process::id(),
            rel.replace('/', "_")
        );
        std::fs::write(&c_path, &out.stdout).unwrap();
        let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
        let mut ran = 0usize;
        let mut last_err = String::new();
        for cc in ["gcc", "clang"] {
            let probe = Command::new(cc).arg("--version").output();
            if probe.is_err() {
                continue;
            }
            let exe = format!("{}-{}", c_path, cc);
            let comp = Command::new(cc)
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-fsanitize=address,undefined",
                    "-fno-sanitize-recover=all",
                    "-I",
                ])
                .arg(&rt)
                .arg(&c_path)
                .arg(rt.join("levy_rt.c"))
                .arg(rt.join("levy_contract.c"))
                .args(["-pthread", "-lm", "-o", &exe])
                .output()
                .unwrap();
            if !comp.status.success() {
                last_err = format!(
                    "{} rejected generated C for {}:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&comp.stderr)
                );
                continue;
            }
            let run = Command::new(&exe).output().unwrap();
            if !run.status.success() {
                last_err = format!(
                    "{} sanitized run failed for {}:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&run.stderr)
                );
                let _ = std::fs::remove_file(&exe);
                continue;
            }
            assert_eq!(String::from_utf8_lossy(&run.stdout), expected);
            let _ = std::fs::remove_file(&exe);
            ran += 1;
        }
        let _ = std::fs::remove_file(&c_path);
        assert!(last_err.is_empty(), "{}", last_err);
        assert!(
            ran >= 2,
            "expected gcc and clang sanitizer builds for {}, only {} compiler(s) available",
            rel,
            ran
        );
    }
}

// ---------------------------------------------------------------------------
// M11 contracts, refinements, purity, loop contracts, and build modes
// ---------------------------------------------------------------------------

#[test]
fn run_m11_contracts_fixture() {
    let rel = "tests/run/m11_contracts";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn m11_contract_diagnostics() {
    for rel in [
        "tests/diagnostics/m11_e0801",
        "tests/diagnostics/m11_e0802",
        "tests/diagnostics/m11_e0803",
        "tests/diagnostics/m11_e0804",
        "tests/diagnostics/m11_e0805",
        "tests/diagnostics/m11_e0806",
        "tests/diagnostics/m11_e0807",
        "tests/diagnostics/m11_e0808",
        "tests/diagnostics/m11_e0810",
        "tests/diagnostics/m11_e0811",
    ] {
        check_diagnostic_snapshot(rel);
    }
}

#[test]
fn m11_examples_12_7_programs() {
    let passing = [
        ("examples/12_7_1_bank.levy", "after=125\n"),
        ("examples/12_7_2_sum.levy", "sum=55\n"),
        ("examples/12_7_3_allpos.levy", "true\n"),
        ("examples/12_7_4_fixed.levy", "7,7\n"),
        ("examples/12_7_5_div.levy", "div by zero\n"),
    ];
    for (rel, expected) in passing {
        let out = levyc().arg("run").arg(rel).output().unwrap();
        assert!(out.status.success(), "{}: {}", rel, String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{}", rel);
    }

    let out = levyc().arg("run").arg("examples/12_7_6_bank_fail.levy").output().unwrap();
    assert!(!out.status.success(), "12_7_6 must abort");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "before\n");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "levy: contract violation (mode=full)\n  blame: caller\n  check: requires\n  function: deposit\n  expr: amount > 0\n  location: 12_7_6_bank_fail.levy:4\n"
    );

    let out = levyc().arg("run").arg("examples/12_7_7_proof_fail.levy").output().unwrap();
    assert!(!out.status.success(), "12_7_7 must abort");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "levy: contract violation (mode=full)\n  blame: callee\n  check: ensures\n  function: double\n  expr: result == n + n + 1\n  location: 12_7_7_proof_fail.levy:5\n"
    );
}

#[test]
fn m11_contract_mode_matrix() {
    // 12_7_6 violates `requires`: off continues, requires/full abort and
    // record their mode names.
    for mode in ["off", "requires", "full"] {
        let out = levyc()
            .arg("run")
            .arg("examples/12_7_6_bank_fail.levy")
            .arg(format!("--contracts={mode}"))
            .output()
            .unwrap();
        if mode == "off" {
            assert!(out.status.success(), "off should skip contract checks");
            assert_eq!(String::from_utf8_lossy(&out.stdout), "before\nafter=95\n");
        } else {
            assert!(!out.status.success(), "{} must abort", mode);
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.starts_with(&format!("levy: contract violation (mode={mode})\n")), "{}", err);
            assert!(err.contains("  blame: caller\n  check: requires\n"), "{}", err);
        }
    }

    // 12_7_7 violates `ensures`: omitted in off/requires, checked in full.
    for mode in ["off", "requires", "full"] {
        let out = levyc()
            .arg("run")
            .arg("examples/12_7_7_proof_fail.levy")
            .arg(format!("--contracts={mode}"))
            .output()
            .unwrap();
        if mode == "full" {
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains("check: ensures"));
        } else {
            assert!(out.status.success(), "{}: {}", mode, String::from_utf8_lossy(&out.stderr));
            assert_eq!(String::from_utf8_lossy(&out.stdout), "got=10\n");
        }
    }

    // Parameter refinements are active in `requires` but not `off`.
    let path = format!("/tmp/opencode/m11-refine-mode-{}.levy", std::process::id());
    std::fs::write(
        &path,
        r#"type Pos = { x: i32 | x > 0 };
fn f(p: Pos) -> i32
    requires p > 0
    ensures result == p
{
    return p;
}
fn main() {
    let x = f(0);
}
"#,
    )
    .unwrap();
    for (mode, expect_ok) in [("off", true), ("requires", false), ("full", false)] {
        let out = levyc().arg("run").arg(&path).arg(format!("--contracts={mode}")).output().unwrap();
        assert_eq!(out.status.success(), expect_ok, "{} mode: {}", mode, String::from_utf8_lossy(&out.stderr));
        if !expect_ok {
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("  blame: refinement\n  check: refinement\n"), "{}", err);
        }
    }

    // `assert` is always active, including off mode.
    let assert_path = format!("/tmp/opencode/m11-assert-mode-{}.levy", std::process::id());
    std::fs::write(
        &assert_path,
        r#"fn main() {
    assert 1 == 2;
}
"#,
    )
    .unwrap();
    for mode in ["off", "requires", "full"] {
        let out = levyc().arg("run").arg(&assert_path).arg(format!("--contracts={mode}")).output().unwrap();
        assert!(!out.status.success(), "assert must remain active in {}", mode);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(&format!("(mode={mode})")), "{}", err);
        assert!(err.contains("  blame: assert\n  check: assert\n"), "{}", err);
    }
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&assert_path);
}

#[test]
fn m11_binary_mode_tag_inspection() {
    let path = format!("/tmp/opencode/m11-mode-{}.levy", std::process::id());
    std::fs::write(
        &path,
        "import std::io;\nfn f(n: i32) -> i32 requires n > 0 ensures result == n { return n; }\nfn main() { io::println(str(f(3))); }\n",
    )
    .unwrap();
    for (mode, expected_num) in [("off", 0), ("requires", 1), ("full", 2)] {
        let exe = format!("/tmp/opencode/m11-mode-{}-{}", std::process::id(), mode);
        let b = levyc()
            .arg("build")
            .arg(&path)
            .arg("-o")
            .arg(&exe)
            .arg(format!("--contracts={mode}"))
            .output()
            .unwrap();
        assert!(b.status.success(), "build {} failed: {}", mode, String::from_utf8_lossy(&b.stderr));
        let strings = Command::new("strings").arg(&exe).output().unwrap();
        let strings = String::from_utf8_lossy(&strings.stdout);
        assert!(
            strings.contains(&format!("levy:contracts={}", mode)),
            "missing mode tag for {}",
            mode
        );
        let nm = Command::new("nm").arg(&exe).output().unwrap();
        let nm = String::from_utf8_lossy(&nm.stdout);
        assert!(nm.contains("levy_contract_mode"), "missing levy_contract_mode symbol for {}", mode);
        assert!(
            nm.contains("levy_contract_mode_tag"),
            "missing levy_contract_mode_tag symbol for {}",
            mode
        );
        let c = levyc().arg("check").arg(&path).arg("--emit-c").arg(format!("--contracts={mode}")).output().unwrap();
        assert!(c.status.success());
        let c = String::from_utf8_lossy(&c.stdout);
        assert!(c.contains(&format!("const uint32_t levy_contract_mode = {}u;", expected_num)) || c.contains(&format!("const uint32_t levy_contract_mode = LEVY_CONTRACT_MODE_{};", mode.to_uppercase())));
        assert!(c.contains(&format!("\"levy:contracts={}\"", mode)));
        let _ = std::fs::remove_file(&exe);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn m11_spec_fn_erasure_and_generic_contract_table() {
    let out = levyc()
        .arg("check")
        .arg("examples/12_7_3_allpos.levy")
        .arg("--emit-c")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c = String::from_utf8_lossy(&out.stdout);
    assert!(!c.contains("levy_fn_m0_is_pos_spec"), "spec fn must not emit a C function");
    assert!(c.contains("\"all_pos\""));
    assert!(c.contains("forall j in 0..i : is_pos_spec(a[j])"));

    let path = format!("/tmp/opencode/m11-generic-table-{}.levy", std::process::id());
    std::fs::write(
        &path,
        r#"fn first[T](a: [T; 2], x: T) -> T
    requires a.len == 2
    ensures result == x
{
    return x;
}
fn main() {
    let v = first([1, 2], 3);
}
"#,
    )
    .unwrap();
    let out = levyc().arg("check").arg(&path).arg("--emit-c").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let c = String::from_utf8_lossy(&out.stdout);
    assert!(c.contains("\"first\", \"result == x\""), "contract table should use source-level generic name:\n{}", c);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn m11_sanitized_with_multiple_c_compilers() {
    let rt = root().join("runtime");
    let cases: Vec<(&str, &str, Option<&str>)> = vec![
        ("tests/run/m11_contracts", "tests/run/m11_contracts/input.levy", Some("expected.stdout")),
        ("examples/12_7_1_bank.levy", "examples/12_7_1_bank.levy", Some("INLINE:after=125\n")),
        ("examples/12_7_2_sum.levy", "examples/12_7_2_sum.levy", Some("INLINE:sum=55\n")),
        ("examples/12_7_3_allpos.levy", "examples/12_7_3_allpos.levy", Some("INLINE:true\n")),
        ("examples/12_7_4_fixed.levy", "examples/12_7_4_fixed.levy", Some("INLINE:7,7\n")),
        ("examples/12_7_5_div.levy", "examples/12_7_5_div.levy", Some("INLINE:div by zero\n")),
        // Failure examples still must compile as strict C11 under sanitizers.
        ("examples/12_7_6_bank_fail.levy", "examples/12_7_6_bank_fail.levy", None),
        ("examples/12_7_7_proof_fail.levy", "examples/12_7_7_proof_fail.levy", None),
    ];
    for (tag, input, expected) in cases {
        let out = levyc().arg("check").arg(input).arg("--emit-c").output().unwrap();
        assert!(out.status.success(), "{}: {}", tag, String::from_utf8_lossy(&out.stderr));
        let c_path = format!(
            "/tmp/opencode/levy-test-m11-{}-{}.c",
            std::process::id(),
            tag.replace(['/', '.'], "_")
        );
        std::fs::write(&c_path, &out.stdout).unwrap();
        let expected_text = expected.map(|e| {
            if let Some(s) = e.strip_prefix("INLINE:") {
                s.to_string()
            } else {
                std::fs::read_to_string(fixture(tag).join(e)).unwrap()
            }
        });
        let mut ran = 0usize;
        let mut last_err = String::new();
        for cc in ["gcc", "clang"] {
            if Command::new(cc).arg("--version").output().is_err() {
                continue;
            }
            let exe = format!("{}-{}", c_path, cc);
            let comp = Command::new(cc)
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-fsanitize=address,undefined",
                    "-fno-sanitize-recover=all",
                    "-I",
                ])
                .arg(&rt)
                .arg(&c_path)
                .arg(rt.join("levy_rt.c"))
                .arg(rt.join("levy_contract.c"))
                .args(["-pthread", "-lm", "-o", &exe])
                .output()
                .unwrap();
            if !comp.status.success() {
                last_err = format!(
                    "{} rejected generated C for {}:\n{}",
                    cc,
                    tag,
                    String::from_utf8_lossy(&comp.stderr)
                );
                continue;
            }
            if let Some(expected_text) = &expected_text {
                let run = Command::new(&exe).output().unwrap();
                if !run.status.success() {
                    last_err = format!(
                        "{} sanitized run failed for {}:\n{}",
                        cc,
                        tag,
                        String::from_utf8_lossy(&run.stderr)
                    );
                    let _ = std::fs::remove_file(&exe);
                    continue;
                }
                assert_eq!(String::from_utf8_lossy(&run.stdout), *expected_text, "{} {}", cc, tag);
            }
            let _ = std::fs::remove_file(&exe);
            ran += 1;
        }
        let _ = std::fs::remove_file(&c_path);
        assert!(last_err.is_empty(), "{}", last_err);
        assert!(ran >= 2, "expected gcc and clang sanitizer builds for {}, got {}", tag, ran);
    }
}

#[test]
fn run_m13_pools_fixture() {
    let rel = "tests/run/m13_pools";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

fn check_m13_abort_fixture(rel: &str) {
    let out = run_fixture(rel);
    assert!(!out.status.success(), "{} should abort", rel);
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected);
}

#[test]
fn run_m13_pool_stale_abort_fixture() {
    check_m13_abort_fixture("tests/run/m13_pool_stale");
}

#[test]
fn run_m13_pool_cross_abort_fixture() {
    check_m13_abort_fixture("tests/run/m13_pool_cross");
}

#[test]
fn run_m13_pool_double_free_abort_fixture() {
    check_m13_abort_fixture("tests/run/m13_pool_double_free");
}

#[test]
fn run_m13_pool_null_abort_fixture() {
    check_m13_abort_fixture("tests/run/m13_pool_null");
}

#[test]
fn run_m13_pool_clear_abort_fixture() {
    check_m13_abort_fixture("tests/run/m13_pool_clear_abort");
}

#[test]
fn diagnostic_m13_pool_nonfixed() {
    check_diagnostic_snapshot("tests/diagnostics/m13_pool_nonfixed");
}

#[test]
fn diagnostic_m13_pool_free_borrowed() {
    check_diagnostic_snapshot("tests/diagnostics/m13_pool_free_borrowed");
}

#[test]
fn diagnostic_m13_pool_get_borrowed() {
    check_diagnostic_snapshot("tests/diagnostics/m13_pool_get_borrowed");
}

#[test]
fn diagnostic_m13_pool_try_free_borrowed() {
    check_diagnostic_snapshot("tests/diagnostics/m13_pool_try_free_borrowed");
}

#[test]
fn m13_sanitized_with_multiple_c_compilers() {
    let rt = root().join("runtime");
    let cases = [
        ("tests/run/m13_pools", true),
        ("tests/run/m13_pool_stale", false),
        ("tests/run/m13_pool_cross", false),
        ("tests/run/m13_pool_double_free", false),
        ("tests/run/m13_pool_null", false),
        ("tests/run/m13_pool_clear_abort", false),
    ];
    for (rel, expect_success) in cases {
        let out = levyc()
            .arg("check")
            .arg(format!("{}/input.levy", rel))
            .arg("--emit-c")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let tag = rel.rsplit('/').next().unwrap();
        let c_path = format!(
            "/tmp/opencode/levy-test-m13-{}-{}-{}.c",
            tag,
            std::process::id(),
            expect_success
        );
        std::fs::write(&c_path, &out.stdout).unwrap();
        let expected_stdout = if expect_success {
            std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap()
        } else {
            String::new()
        };
        let expected_stderr = if expect_success {
            String::new()
        } else {
            std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap()
        };
        let mut ran = 0usize;
        let mut last_err = String::new();
        for cc in ["gcc", "clang"] {
            if Command::new(cc).arg("--version").output().is_err() {
                continue;
            }
            let exe = format!(
                "/tmp/opencode/levy-test-m13-{}-{}-{}-{}",
                tag,
                std::process::id(),
                expect_success,
                cc
            );
            let comp = Command::new(cc)
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-fsanitize=address,undefined",
                    "-fno-sanitize-recover=all",
                    "-I",
                ])
                .arg(&rt)
                .arg(&c_path)
                .arg(rt.join("levy_rt.c"))
                .arg(rt.join("levy_contract.c"))
                .args(["-pthread", "-lm", "-o", &exe])
                .output()
                .unwrap();
            if !comp.status.success() {
                last_err = format!(
                    "{} rejected generated C for {}:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&comp.stderr)
                );
                continue;
            }
            let run = Command::new(&exe).output().unwrap();
            if run.status.success() != expect_success {
                last_err = format!(
                    "{} sanitized run had unexpected status for {}:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&run.stderr)
                );
                let _ = std::fs::remove_file(&exe);
                continue;
            }
            if expect_success {
                assert_eq!(String::from_utf8_lossy(&run.stdout), expected_stdout);
                assert_eq!(String::from_utf8_lossy(&run.stderr), "");
            } else {
                assert_eq!(String::from_utf8_lossy(&run.stderr), expected_stderr);
            }
            let _ = std::fs::remove_file(&exe);
            ran += 1;
        }
        let _ = std::fs::remove_file(&c_path);
        assert!(last_err.is_empty(), "{}", last_err);
        assert!(
            ran >= 2,
            "expected gcc and clang sanitizer builds for {}, only {} compiler(s) available",
            rel,
            ran
        );
    }
}


// ---------------------------------------------------------------------------
// M14: threads and typed queues
// ---------------------------------------------------------------------------

fn assert_run_fixture_stdout(rel: &str) {
    let out = run_fixture(rel);
    assert!(out.status.success(), "{} failed: {}", rel, String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{}", rel);
}

fn assert_run_fixture_stderr_failure(rel: &str) {
    let out = run_fixture(rel);
    assert!(!out.status.success(), "{} should fail", rel);
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected, "{}", rel);
}

#[test]
fn run_m14_thread_pool_fixture() {
    assert_run_fixture_stdout("tests/run/m14_thread_pool");
}

#[test]
fn run_m14_threads_fixture() {
    assert_run_fixture_stdout("tests/run/m14_threads");
}

#[test]
fn run_m14_queues_fixture() {
    assert_run_fixture_stdout("tests/run/m14_queues");
}

#[test]
fn run_m14_split_fixture() {
    assert_run_fixture_stdout("tests/run/m14_split");
}

#[test]
fn run_m14_contained_fixture() {
    assert_run_fixture_stdout("tests/run/m14_contained");
}

#[test]
fn run_m14_reply_queue_fixture() {
    assert_run_fixture_stdout("tests/run/m14_reply_queue");
}

#[test]
fn run_m14_assert_failure_fixture() {
    assert_run_fixture_stderr_failure("tests/run/m14_assert_failure");
}

#[test]
fn run_m14_spawn_abort_fixture() {
    assert_run_fixture_stderr_failure("tests/run/m14_spawn_abort");
}

#[test]
fn m14_asserts_stay_enabled_in_release() {
    let exe = "/tmp/opencode/levy-test-m14-assert-release";
    let b = levyc()
        .arg("build")
        .arg("tests/run/m14_assert_failure/input.levy")
        .arg("-o")
        .arg(exe)
        .arg("--release")
        .output()
        .unwrap();
    assert!(b.status.success(), "{}", String::from_utf8_lossy(&b.stderr));
    let run = Command::new(exe).output().unwrap();
    assert!(!run.status.success(), "assert must remain checked in release builds");
    let expected = std::fs::read_to_string(fixture("tests/run/m14_assert_failure").join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stderr), expected.replace("(mode=full)", "(mode=requires)"));
    let _ = std::fs::remove_file(exe);
}

#[test]
fn m14_diagnostics() {
    for rel in [
        "tests/diagnostics/m14_non_flat",
        "tests/diagnostics/m14_cyclic_queue",
        "tests/diagnostics/m14_moved_endpoint",
        "tests/diagnostics/m14_non_flat_global",
    ] {
        check_diagnostic_snapshot(rel);
    }
}

#[test]
fn m14_sanitized_with_multiple_c_compilers() {
    let rt = root().join("runtime");
    for rel in [
        "tests/run/m14_thread_pool",
        "tests/run/m14_threads",
        "tests/run/m14_queues",
        "tests/run/m14_split",
        "tests/run/m14_contained",
        "tests/run/m14_reply_queue",
    ] {
        let tag = rel.rsplit('/').next().unwrap();
        let out = levyc()
            .arg("check")
            .arg(format!("{}/input.levy", rel))
            .arg("--emit-c")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}: {}", rel, String::from_utf8_lossy(&out.stderr));
        let c_path = format!("/tmp/opencode/levy-test-{}-{}.c", tag, std::process::id());
        std::fs::write(&c_path, &out.stdout).unwrap();
        let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
        let mut ran = 0usize;
        let mut last_err = String::new();
        for cc in ["gcc", "clang"] {
            if Command::new(cc).arg("--version").output().is_err() {
                continue;
            }
            let exe = format!("/tmp/opencode/levy-test-{}-{}-{}", tag, std::process::id(), cc);
            let comp = Command::new(cc)
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-fsanitize=address,undefined",
                    "-fno-sanitize-recover=all",
                    "-I",
                ])
                .arg(&rt)
                .arg(&c_path)
                .arg(rt.join("levy_rt.c"))
                .arg(rt.join("levy_contract.c"))
                .args(["-pthread", "-lm", "-o", &exe])
                .output()
                .unwrap();
            if !comp.status.success() {
                last_err = format!(
                    "{} {} rejected generated C:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&comp.stderr)
                );
                continue;
            }
            let run = Command::new(&exe).output().unwrap();
            if !run.status.success() {
                last_err = format!(
                    "{} {} sanitized run failed:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&run.stderr)
                );
                let _ = std::fs::remove_file(&exe);
                continue;
            }
            assert_eq!(String::from_utf8_lossy(&run.stdout), expected, "{} {}", cc, rel);
            let _ = std::fs::remove_file(&exe);
            ran += 1;
        }
        let _ = std::fs::remove_file(&c_path);
        assert!(last_err.is_empty(), "{}", last_err);
        assert!(
            ran >= 2,
            "expected gcc and clang sanitizer builds for {}, only {} ran",
            rel,
            ran
        );
    }
}


#[test]
fn run_ffi_libc_fixture() {
    let rel = "tests/run/ffi_libc";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn m15_boundary_types_diagnostic() {
    check_diagnostic_snapshot("tests/diagnostics/m15_boundary_types");
}

#[test]
fn m15_declaration_errors_diagnostic() {
    check_diagnostic_snapshot("tests/diagnostics/m15_declaration_errors");
}

fn ffi_temp_dir(tag: &str) -> PathBuf {
    let base = if Path::new("/tmp/opencode").is_dir() {
        PathBuf::from("/tmp/opencode")
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(format!("levy-ffi-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn ffi_header_snapshot() {
    let rel = "tests/ffi/interop";
    let dir = ffi_temp_dir("header");
    let header_path = dir.join("out.h");
    let out = levyc()
        .arg("check")
        .arg(format!("{}/input.levy", rel))
        .arg("--header")
        .arg(&header_path)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let actual = std::fs::read_to_string(&header_path).unwrap();
    let expected = std::fs::read_to_string(fixture(rel).join("expected.h")).unwrap();
    assert_eq!(actual, expected);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ffi_interop_sanitized_with_multiple_c_compilers() {
    let rel = "tests/ffi/interop";
    let dir = ffi_temp_dir("interop");
    let c_path = dir.join("gen.c");
    let header_path = dir.join("out.h");
    let out = levyc()
        .arg("check")
        .arg(format!("{}/input.levy", rel))
        .arg("--emit-c")
        .arg("--header")
        .arg(&header_path)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    std::fs::write(&c_path, &out.stdout).unwrap();
    let rt = root().join("runtime");
    let helper = fixture(rel).join("helper.c");
    let driver = fixture(rel).join("driver.c");
    let expected_out = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    let mut ran = 0usize;
    let mut last_err = String::new();
    for cc in ["gcc", "clang"] {
        if Command::new(cc).arg("--version").output().is_err() {
            continue;
        }
        let exe = dir.join(format!("interop-{}", cc));
        let comp = Command::new(cc)
            .args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-fsanitize=address,undefined",
                "-fno-sanitize-recover=all",
                "-DLEVY_NO_MAIN",
                "-I",
            ])
            .arg(&rt)
            .arg("-I")
            .arg(&dir)
            .arg(&c_path)
            .arg(&helper)
            .arg(&driver)
            .arg(rt.join("levy_rt.c"))
            .arg(rt.join("levy_contract.c"))
            .args(["-lm", "-o"])
            .arg(&exe)
            .output()
            .unwrap();
        if !comp.status.success() {
            last_err = format!(
                "{} rejected FFI interop C:\n{}",
                cc,
                String::from_utf8_lossy(&comp.stderr)
            );
            continue;
        }
        let run = Command::new(&exe).output().unwrap();
        if !run.status.success() {
            last_err = format!(
                "{} FFI interop run failed:\n{}",
                cc,
                String::from_utf8_lossy(&run.stderr)
            );
            continue;
        }
        let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
        if stdout != expected_out {
            last_err = format!(
                "{} FFI interop output mismatch:\nexpected:\n{}\nactual:\n{}",
                cc, expected_out, stdout
            );
            continue;
        }
        ran += 1;
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        ran >= 2,
        "expected gcc and clang sanitizer builds, only {} compiler(s) available:\n{}",
        ran,
        last_err
    );
}

#[test]
fn run_m16_str_fixture() {
    let rel = "tests/run/m16_str";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m16_arr_fixture() {
    let rel = "tests/run/m16_arr";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m16_io_fixture() {
    let rel = "tests/run/m16_io";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m16_io_streams_fixture() {
    use std::io::Write as _;
    let rel = "tests/run/m16_io_streams";
    let mut child = levyc()
        .arg("run")
        .arg(format!("{}/input.levy", rel))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"first line\n second \n\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected_out = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected_out);
    let expected_err = std::fs::read_to_string(fixture(rel).join("expected.stderr")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stderr), expected_err);
}

#[test]
fn run_m16_format_variadic_fixture() {
    let rel = "tests/run/m16_format";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m16_stdlib_unit_fixture() {
    let rel = "tests/run/m16_stdlib";
    let out = run_fixture(rel);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn run_m16_spec_section10_examples() {
    for rel in [
        "tests/run/m16_sec10_1",
        "tests/run/m16_sec10_2",
        "tests/run/m16_sec10_4",
        "tests/run/m16_sec10_5",
    ] {
        let out = run_fixture(rel);
        assert!(
            out.status.success(),
            "{} stderr: {}",
            rel,
            String::from_utf8_lossy(&out.stderr)
        );
        let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    }
}

#[test]
fn m16_sanitized_with_multiple_c_compilers() {
    let rt = root().join("runtime");
    for rel in [
        "tests/run/m16_str",
        "tests/run/m16_arr",
        "tests/run/m16_format",
        "tests/run/m16_stdlib",
        "tests/run/m16_sec10_4",
    ] {
        let tag = rel.rsplit('/').next().unwrap();
        let out = levyc()
            .arg("check")
            .arg(format!("{}/input.levy", rel))
            .arg("--emit-c")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}: {}", rel, String::from_utf8_lossy(&out.stderr));
        let c_path = format!("/tmp/opencode/levy-test-{}-{}.c", tag, std::process::id());
        std::fs::write(&c_path, &out.stdout).unwrap();
        let expected = std::fs::read_to_string(fixture(rel).join("expected.stdout")).unwrap();
        let mut ran = 0usize;
        let mut last_err = String::new();
        for cc in ["gcc", "clang"] {
            if Command::new(cc).arg("--version").output().is_err() {
                continue;
            }
            let exe = format!("/tmp/opencode/levy-test-{}-{}-{}", tag, std::process::id(), cc);
            let comp = Command::new(cc)
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-fsanitize=address,undefined",
                    "-fno-sanitize-recover=all",
                    "-I",
                ])
                .arg(&rt)
                .arg(&c_path)
                .arg(rt.join("levy_rt.c"))
                .arg(rt.join("levy_contract.c"))
                .args(["-pthread", "-lm", "-o", &exe])
                .output()
                .unwrap();
            if !comp.status.success() {
                last_err = format!(
                    "{} rejected generated C for {}:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&comp.stderr)
                );
                continue;
            }
            let run = Command::new(&exe).output().unwrap();
            if !run.status.success() {
                last_err = format!(
                    "{} sanitized run failed for {}:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&run.stderr)
                );
                let _ = std::fs::remove_file(&exe);
                continue;
            }
            if String::from_utf8_lossy(&run.stdout) != expected {
                last_err = format!(
                    "{} sanitized output mismatch for {}:\n{}",
                    cc,
                    rel,
                    String::from_utf8_lossy(&run.stdout)
                );
                let _ = std::fs::remove_file(&exe);
                continue;
            }
            let _ = std::fs::remove_file(&exe);
            ran += 1;
        }
        let _ = std::fs::remove_file(&c_path);
        assert!(last_err.is_empty(), "{}", last_err);
        assert!(
            ran >= 2,
            "expected gcc and clang sanitizer builds for {}, only {} compiler(s) available",
            rel,
            ran
        );
    }
}
