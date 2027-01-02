use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let base = Path::new("/tmp/opencode");
        let base = if base.is_dir() {
            base.to_owned()
        } else {
            std::env::temp_dir()
        };
        let dir = base.join(format!("levy-m20-{}-{name}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn invoke(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_levyc"))
            .current_dir(&self.0)
            .env("LEVY_STD_DIR", "std")
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> Output {
        let out = self.invoke(args);
        assert!(
            out.status.success(),
            "{args:?}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn standard_projects_build_and_run_their_own_tests() {
    let t = Scratch::new("projects");
    let std_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
    for (name, test, stdout, stderr) in [
        ("arr", "sort", "", ""),
        ("io", "console", "hello, Levy!\n", "stderr\n"),
        ("str", "text", "", ""),
        ("thread", "hardware", "", ""),
        ("testy", "core", "", ""),
    ] {
        let dir = std_dir.join(name);
        let path = dir.to_str().unwrap();
        t.ok(&["check", path]);
        for profile in ["debug", "release"] {
            let object = format!("{name}-{profile}.o");
            t.ok(&["build", path, "--profile", profile, "-o", &object]);
            assert!(fs::metadata(t.0.join(&object)).unwrap().len() > 0);
        }
        for entry in fs::read_dir(dir.join("tests")).unwrap() {
            let source = entry.unwrap().path();
            if !source.extension().is_some_and(|ext| ext == "levy") {
                continue;
            }
            let result = t.ok(&["run", source.to_str().unwrap(), "--contracts=full"]);
            if name != "testy" && source.file_stem().unwrap() == test {
                assert_eq!(result.stdout, stdout.as_bytes(), "{name}");
                assert_eq!(result.stderr, stderr.as_bytes(), "{name}");
            } else {
                let output = String::from_utf8(result.stdout).unwrap();
                assert!(output.contains("RESULT: [PASS]"), "{source:?}: {output}");
                assert!(result.stderr.is_empty(), "{source:?}");
            }
        }
    }
}

#[test]
fn testy_design_examples_run_verbatim() {
    let t = Scratch::new("examples");
    let design = include_str!("../../../std/testy/DESIGN.md");
    let mut count = 0;
    for block in design.split("```levy\n").skip(1) {
        let source = block.split("```").next().unwrap();
        if source.starts_with("import std::testy;") && source.contains("fn main()") {
            count += 1;
            t.write("example.levy", source);
            let out = t.ok(&["run", "example.levy", "--contracts=full"]);
            let stdout = String::from_utf8(out.stdout).unwrap();
            assert!(stdout.contains("[PASS]") && stdout.contains("0 failed"));
        }
    }
    assert_eq!(count, 3);
}

#[test]
fn testy_failure_control_and_golden_reports() {
    let t = Scratch::new("reports");
    t.write(
        "reports.levy",
        r#"import std::testy;
fn cleanup(x: &i32) { *x += 1; }
fn main() {
    var calls = 0;
    let cfg = testy::Config { format: testy::OutputFormat.Tap, title: "<&\"",
        jsonl_path: "report.jsonl", junit_path: "report.xml", max_failures: 2, .. };
    let s = testy::run(cfg, |r| {
        testy::suite(r, "io", |r| {
            testy::skip(r, "file", "offline");
            testy::test_try(r, "hard", |t| {
                defer cleanup(&calls);
                testy::note(t, "\x01\n\t\\\"");
                testy::require_str_eq(t, "a&b", "a<b")?;
                calls += 100;
                return Ok(());
            });
            testy::xfail(r, "fixed", "issue", |t| { testy::expect_true(t, true); });
            testy::test(r, "halted", |t| { calls += 10; });
        });
    });
    assert calls == 1 && s.total == 3 && s.assertions == 2 && s.failed == 1 && s.xpassed == 1;
    testy::exit_for_summary(&const s);
}"#,
    );
    let out = t.invoke(&["run", "reports.levy"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("TAP version 13\nok 1 - io :: file # SKIP offline\nnot ok 2 - io :: hard\n  ---\n  kind: StringDiff\n"));
    assert!(stdout.ends_with("  ...\nnot ok 3 - io :: fixed (unexpected pass) issue\n1..3\n"));
    let log = fs::read_to_string(t.0.join("report.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 7);
    assert!(log.contains(r#""val":"\u0001\n\t\\\"""#), "{log}");
    let xml = fs::read_to_string(t.0.join("report.xml")).unwrap();
    assert!(xml.contains(r#"name="&lt;&amp;&quot;" tests="3" failures="2" skipped="1""#));
    assert!(xml.contains("a&lt;b") && xml.contains("a&amp;b"));
    assert_eq!(xml.matches("<failure ").count(), 2);
    assert_eq!(xml.matches("<skipped ").count(), 1);
}

#[test]
fn testy_snapshot_replay_and_shrinking() {
    let t = Scratch::new("snapshot");
    t.write(
        "snap.levy",
        r#"import std::testy;
import std::io;
fn main() {
    let cfg = testy::Config { color: testy::ColorMode.Never, max_width: 90, fail_fast: true, .. };
    let s = testy::run(cfg, |r| {
        testy::test(r, "missing", |t| { testy::expect_snapshot(t, "golden", "new"); });
        testy::test(r, "halt", |t| { abort("fail_fast"); });
    });
    assert s.failed == 1 && s.total == 1;
    let updated = testy::run(testy::Config { format: testy::OutputFormat.Jsonl,
        update_snapshots: true, .. }, |r| {
        testy::test_try(r, "update", |t| {
            testy::require_snapshot(t, "golden", "first")?;
            testy::require_snapshot(t, "golden", "a\nb")?;
            return Ok(());
        });
    });
    assert updated.snap_updated == 1;
    let failed = testy::run(testy::Config { format: testy::OutputFormat.Quiet, color: testy::ColorMode.Never, .. }, |r| {
        testy::test_try(r, "read", |t| {
            let raw = testy::require_ok(t, io::read_file("golden"))?;
            testy::require_snapshot(t, "golden", raw[..])?;
            testy::expect_snapshot(t, "golden", "a\nc");
            return Ok(());
        });
        let pc = testy::PropConfig { seed: 42, trials: 10, .. };
        testy::for_all_i64(r, "int", -100, 100, pc, |t, x| { testy::expect_lt(t, x, 17); });
        testy::for_all_i64_pair(r, "pair", -100, 100, pc, |t, x, y| { testy::expect_lt(t, x + y, 17); });
        testy::for_all_i64_slice(r, "slice", 8, -100, 100, pc, |t, xs| { testy::expect_lt(t, xs.len, 2); });
        testy::for_all_bytes(r, "bytes", 8, pc, |t, xs| { testy::expect_lt(t, xs.len, 2); });
    });
    assert failed.failed == 5 && failed.assertions == 21;
}"#,
    );
    let out = t.ok(&["run", "snap.levy"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("missing snapshot 'golden'"));
    assert!(text.contains(r#""status":"SnapUpdated""#));
    assert!(text.contains("- 2 | b") && text.contains("+ 2 | c"));
    assert!(text.contains("minimal  input : 17") && text.contains("minimal  input : (17, 0)"));
    assert_eq!(text.matches("minimal  input : [0, 0]").count(), 2);
    assert_eq!(text.matches("seed: 0x000000000000002a").count(), 4);
    assert_eq!(fs::read_to_string(t.0.join("golden")).unwrap(), "a\nb");
    fs::remove_file(t.0.join("golden")).unwrap();
    assert_eq!(text.as_bytes(), t.ok(&["run", "snap.levy"]).stdout);
}

#[test]
fn std_override_uses_its_own_entry_imports_and_dependencies() {
    let t = Scratch::new("imports");
    t.write(
        "main.levy",
        "import std::io; import std::io::{answer}; fn main() -> i32 { io::answer() + answer() }",
    );
    t.write("helper.levy", "wrong package");
    t.write("std/io.levy", "pub fn answer() -> i32 { 21 }");
    assert_eq!(t.invoke(&["run", "main.levy"]).status.code(), Some(42));
    t.write(
        "std/io/levy.toml",
        "[package]\nkind='lib'\nentry='api.levy'\n[dependencies]\ncalc={path='../math'}",
    );
    t.write("std/io/api.levy", "pub import helper::{answer};");
    t.write(
        "std/io/helper.levy",
        "import calc; pub fn answer() -> i32 { calc::base() + 1 }",
    );
    t.write("std/math/lib.levy", "pub fn base() -> i32 { 41 }");
    assert_eq!(t.invoke(&["run", "main.levy"]).status.code(), Some(84));
    t.write(
        "std/io/helper.levy",
        "import std::io; pub fn answer() -> i32 { 42 }",
    );
    let out = t.invoke(&["check", "main.levy"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cyclic import"));
}

#[test]
fn invalid_override_reports_the_selected_manifest() {
    let t = Scratch::new("broken");
    t.write("main.levy", "import std::io; fn main() {}");
    t.write("std/io.levy", "pub fn other() {}");
    for (settings, expected) in [
        ("kind = 'bin'", "requires package kind `lib`"),
        ("kind = 'lib'", "missing entry"),
        ("nonsense = 'bad'", "levy.toml:2: unknown key"),
    ] {
        t.write("std/io/levy.toml", &format!("[package]\n{settings}\n"));
        let out = t.invoke(&["check", "main.levy"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1));
        assert!(
            err.contains("E0905") && err.contains("io/levy.toml") && err.contains(expected),
            "{err}"
        );
    }
}
