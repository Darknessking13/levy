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
            "{args:?}: {}",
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
    ] {
        let dir = std_dir.join(name);
        let path = dir.to_str().unwrap();
        t.ok(&["check", path]);
        for profile in ["debug", "release"] {
            let object = format!("{name}-{profile}.o");
            t.ok(&["build", path, "--profile", profile, "-o", &object]);
            assert!(fs::metadata(t.0.join(&object)).unwrap().len() > 0);
        }
        let test = dir.join(format!("tests/{test}.levy"));
        let result = t.ok(&["run", test.to_str().unwrap(), "--contracts=full"]);
        assert_eq!(result.stdout, stdout.as_bytes(), "{name}");
        assert_eq!(result.stderr, stderr.as_bytes(), "{name}");
    }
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
