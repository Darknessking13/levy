use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let base = Path::new("/tmp/opencode");
        let base = if base.is_dir() {
            base.to_owned()
        } else {
            std::env::temp_dir()
        };
        let dir = base.join(format!("levy-m19-{}-{name}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn invoke(&self, cwd: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_levyc"))
            .current_dir(self.0.join(cwd))
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, cwd: &str, args: &[&str]) -> String {
        let out = self.invoke(cwd, args);
        assert!(
            out.status.success(),
            "{cwd} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn fails(&self, cwd: &str, args: &[&str], expected: &str) {
        let out = self.invoke(cwd, args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            matches!(out.status.code(), Some(1 | 2))
                && err.contains(expected)
                && !err.contains("panicked"),
            "{cwd} {args:?}: expected {expected}, got {err}"
        );
    }

    fn sanitized(&self, source: &str, expected: &str) {
        self.write("test.c", source);
        self.compile_and_run(&["test.c"], expected);
    }

    fn compile_and_run(&self, inputs: &[&str], expected: &str) {
        let rt = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime");
        for cc in ["gcc", "clang"] {
            let exe = self.0.join(cc);
            let out = Command::new(cc)
                .current_dir(&self.0)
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
                .args(inputs)
                .arg(rt.join("levy_rt.c"))
                .arg(rt.join("levy_contract.c"))
                .args(["-pthread", "-lm", "-o"])
                .arg(&exe)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{cc}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let result = Command::new(exe).output().unwrap();
            assert!(
                result.status.success(),
                "{cc}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(result.stdout, expected.as_bytes());
            assert!(result.stderr.is_empty());
        }
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn init_and_project_commands() {
    let t = Temp::new("init");
    t.fails(".", &["check"], "no levy.toml");
    t.ok(".", &["init", "demo"]);
    t.ok("demo/src", &["check"]);
    t.ok(".", &["check", "demo/levy.toml"]);
    t.ok(".", &["build", "demo"]);
    assert!(t.0.join("demo/build/debug/demo").is_file());
    assert_eq!(t.ok("demo/src", &["run"]), "Hello, Levy!\n");
    assert_eq!(t.ok(".", &["run", "--root", "demo"]), "Hello, Levy!\n");
    t.write("demo/src/main.levy", "fn main() {}\n");
    t.fails("demo", &["init"], "refusing to overwrite");
    assert_eq!(
        fs::read_to_string(t.0.join("demo/src/main.levy")).unwrap(),
        "fn main() {}\n"
    );
    t.write("other/src/main.levy", "keep");
    t.fails(".", &["init", "other"], "refusing to overwrite");
    assert!(!t.0.join("other/levy.toml").exists());
    t.fails(".", &["init", "bad name"], "invalid package name");
    t.ok(".", &["init", "my library", "--name", "math", "--lib"]);
    t.ok("my library", &["check"]);
    t.ok("my library", &["build", "--release"]);
    assert!(t.0.join("my library/build/release/math.o").is_file());
    t.fails("my library", &["run"], "cannot run a library");
}

#[test]
fn root_override_and_public_module_paths() {
    let t = Temp::new("override");
    t.write(
        "levy.toml",
        "[package]\nentry='nested/demo.levy'\n[dependencies]\nkit='kit'",
    );
    t.write("kit/lib.levy", "pub import std::io;");
    t.write("kit/tools.levy", "pub import std::io as log;");
    t.write("nested/levy.toml", "[unrecognized]");
    t.write("nested/demo.levy", "import kit; import kit::tools; fn main() { kit::io::println(\"one\"); kit::tools::log::println(\"two\"); tools::log::println(\"three\"); }");
    t.fails("nested", &["check", "demo.levy"], "unknown table");
    let expected = "one\ntwo\nthree\n";
    assert_eq!(
        t.ok("nested", &["run", "demo.levy", "--root", ".."]),
        expected
    );
    assert_eq!(t.ok(".", &["run"]), expected);
    t.ok("nested", &["build", "demo.levy", "--root", ".."]);
    assert!(t.0.join("nested/a.out").is_file());
    t.write("kit/levy.toml", "[dependencies]\na='missing'");
    t.fails(".", &["check"], "kit/levy.toml:2: dependency `a`");
}

#[test]
fn levy_reexports_and_c_exports_are_separate() {
    let t = Temp::new("library");
    t.ok(".", &["init", "--lib", "--name", "sample"]);
    t.write(
        "src/lib.levy",
        "pub import helper::{answer}; export \"call_answer\" fn call() -> i32 { answer() }",
    );
    t.write("helper.levy", "pub fn answer() -> i32 { 42 }");
    t.ok(".", &["build", "--header", "sample.h"]);
    let hdr = fs::read_to_string(t.0.join("sample.h")).unwrap();
    assert!(hdr.contains("call_answer("));
    assert!(!hdr.contains(" answer("));
    t.write("host.c", "#include \"sample.h\"\nint main(void) { levy_init(0, 0); int x = call_answer(); levy_exit(); return x != 42; }\n");
    t.compile_and_run(&["host.c", "build/debug/sample.o"], "");
    t.write("sample.c", &t.ok(".", &["check", "--emit-c"]));
    t.compile_and_run(&["host.c", "sample.c"], "");
}

#[test]
fn manifest_paths_profile_and_flag_precedence() {
    let t = Temp::new("config");
    t.write(
        "levy.toml",
        r#"[package]
name = 'example'
version = "0.2.3"
entry = "source/entry#1.levy" # keep hashes inside strings
[build]
profile = "release"
output = 'bin/default'
contracts = "off"
opt-level = 1
[profile.release]
contracts = "full"
opt-level = 3
output = "bin/\u0072elease"
"#,
    );
    t.write("source/entry#1.levy", "fn main() -> i32 { 0 }");
    t.write("source/alt.levy", "fn main() -> i32 { 7 }");
    for (flags, mode) in [
        (vec![], "full"),
        (vec!["--profile=debug"], "off"),
        (vec!["--release", "--contracts=requires"], "requires"),
        (vec!["--profile", "debug", "--contracts=full"], "full"),
    ] {
        let mut args = vec!["check", "--emit-c"];
        args.extend(flags);
        assert!(t
            .ok("source", &args)
            .contains(&format!("levy:contracts={mode}")));
    }
    t.ok("source", &["build"]);
    t.ok("source", &["build", "--profile=debug"]);
    t.ok("source", &["build", "-o", "override"]);
    for name in ["bin/release", "bin/default", "source/override"] {
        assert!(t.0.join(name).is_file());
    }
    assert_eq!(
        t.invoke("source", &["run", "alt.levy"]).status.code(),
        Some(7)
    );
    t.fails(".", &["check", "--release", "--profile=debug"], "only one");
    t.fails(".", &["check", "--profile=bogus"], "expected profile");
}

#[test]
fn malformed_manifests_are_diagnosed_even_for_explicit_files() {
    let t = Temp::new("invalid");
    t.write("main.levy", "fn main() {}");
    for (text, problem) in [
        ("[package]\nname = 7", "quoted string"),
        ("[package]\nname = 'ok'\nname = 'bad'", "duplicate key"),
        ("[package]\nversion = '1.02.0'", "MAJOR.MINOR.PATCH"),
        ("[package]\nentry = 'x.c'", "entry must"),
        ("[package]\nname = \"oops", "unterminated"),
        ("[package]\nname = 'ok' xyz", "unexpected text"),
        ("[package]\nversion = \"\\uD800\"", "Unicode scalar"),
        ("[package]\n[package]", "duplicate table"),
        ("[profile.fast]", "unknown table"),
        ("[profile.release]\nopt-level = 4", "opt-level"),
        ("[build]\ncontracts = 'prove'", "E0809"),
        ("[build]\ncontracts = 'fast'", "expected contracts"),
        ("[build]\noutput = '../oops'", "project-relative"),
        ("[build]\noutput = 'main.levy'", "project-relative"),
        ("[build]\nunknown = true", "unknown key"),
        ("[dependencies]\nstd = 'bad'", "reserved"),
        ("[dependencies]\nx = { url = 'bad' }", "expected `path`"),
        ("[dependencies]\nx = { path = 'missing' }", "dependency `x`"),
    ] {
        t.write("levy.toml", text);
        t.fails(".", &["check", "main.levy"], problem);
        t.fails(".", &["check"], "levy.toml:");
    }
    t.write("levy.toml", "[dependencies]\nx = 'lib'");
    t.write("lib/levy.toml", "[dependencies]\napp = '..'");
    t.fails(".", &["check"], "cyclic dependency");
    t.write("lib/levy.toml", "");
    t.fails(".", &["check"], "missing entry");
}

#[test]
fn dependency_scopes_and_transitive_exports() {
    let t = Temp::new("deps");
    t.write(
        "app/levy.toml",
        "[dependencies]\napi = {path = '../facade'}\nother = '../extra.levy'\n",
    );
    t.write("extra.levy", "pub fn extra() -> i32 { 1 }");
    t.write("app/src/main.levy", r#"import std::io;
import api;
import api::nested::{twice};
import api::{nested, identity};
import other;
fn main() {
    let a: [i32; api::SIZE] = [1, 2];
    let value: api::Data = api::make();
    io::println(str(identity(value.x) + twice(2) + api::nested::twice(3) + nested::twice(4) + other::extra()));
    io::println(str(a, api::Choice.A, api::Choice.B(7), api::Choice.C { z: 9 }));
}"#);
    t.write(
        "facade/levy.toml",
        "[package]\nkind='lib'\nentry='public.levy'\n[dependencies]\ninner='../core'",
    );
    t.write(
        "facade/public.levy",
        "pub import inner::{Data, make, SIZE, Choice, identity}; pub import inner as nested;",
    );
    t.write("core/levy.toml", "[package]\nkind = 'lib'");
    t.write(
        "core/src/lib.levy",
        "pub import model::{Data, make, SIZE, Choice, identity}; pub fn twice(x:i32) -> i32 {x*2}",
    );
    t.write("core/model.levy", "pub struct Data { pub x: i32, secret: i32 } pub enum Choice { A, B(i32), C { z:i32 } } pub fn make() -> Data { Data { x: 23, secret: 99 } } pub const SIZE: i32 = 2; pub fn identity[T](v:T) -> T { v }");
    t.write("app/model.levy", "invalid source in unrelated package");
    let expected = "42\n[1, 2]AB(7)C { z: 9 }\n";
    assert_eq!(t.ok("app/src", &["run"]), expected);
    let c = t.ok(".", &["check", "app", "--emit-c"]);
    t.sanitized(&c, expected);
}

#[test]
fn shared_globals_initialize_once_before_consumers() {
    let t = Temp::new("globals");
    t.write("levy.toml", "[dependencies]\nbase = 'shared.levy'");
    t.write(
        "shared.levy",
        "import std::io; fn start() -> i32 { io::println(\"start\"); 40 } pub let seed = start();",
    );
    t.write("a.levy", "pub import base::{seed};");
    t.write("b.levy", "import shared; pub let next = shared::seed + 1;");
    t.write("main.levy", "import std::io; import a; import b; let result = b::next + a::seed - 39; fn main() { io::println(str(result)); }");
    let expected = "start\n42\n";
    assert_eq!(t.ok(".", &["run"]), expected);
    t.sanitized(&t.ok(".", &["check", "--emit-c"]), expected);
}

#[test]
fn visibility_conflicts_diamonds_and_cycles() {
    let t = Temp::new("visibility");
    t.write("levy.toml", "");
    t.write("base.levy", "pub fn value() -> i32 { 4 } fn hidden() {} pub struct Data { secret:i32 } pub fn get() -> Data { Data { secret: 2 } }");
    t.write(
        "view.levy",
        "pub import base::{value, Data, get}; import base as detail;",
    );
    t.write("left.levy", "pub import view::{value};");
    t.write("right.levy", "pub import view as shared;");
    t.write(
        "main.levy",
        "import left; import right; fn main() -> i32 { left::value() - right::shared::value() }",
    );
    t.ok(".", &["run"]);
    for (text, problem) in [
        ("pub import base::{hidden}; fn main() {}", "E1003"),
        ("import view::detail; fn main() {}", "E1003"),
        ("import view; fn main() { base::value(); }", "E1001"),
        (
            "import view; fn main() { view::missing::value(); }",
            "E1001",
        ),
        ("import view; fn main() { view::detail::value(); }", "E1003"),
        (
            "import view; fn main() { let x = view::get().secret; }",
            "E1003",
        ),
        (
            "import view; fn main() { let x = view::Data { secret: 9 }; }",
            "E1003",
        ),
        (
            "import view::{Data, get}; fn main() { let Data { secret } = get(); }",
            "E1003",
        ),
        (
            "import view as value; import base::{value}; fn main() {}",
            "E1002",
        ),
        (
            "import view::{value}; import base as value; fn main() {}",
            "E1002",
        ),
        ("import main; fn main() {}", "cyclic import"),
    ] {
        t.write("main.levy", text);
        t.fails(".", &["check"], problem);
    }
}

#[test]
fn shipped_example_is_a_buildable_project() {
    let t = Temp::new("example");
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project");
    let dir = project.to_str().unwrap();
    assert_eq!(t.ok(dir, &["run"]), "Hello, Levy!\n");
    let c = t.ok(dir, &["check", "--release", "--emit-c"]);
    t.sanitized(&c, "Hello, Levy!\n");
}
