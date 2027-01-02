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
        let dir = base.join(format!("levy-m21-{}-{name}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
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

    fn ok(&self, cwd: &str, args: &[&str]) -> Output {
        let out = self.invoke(cwd, args);
        assert!(
            out.status.success(),
            "{cwd} {args:?}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn fails(&self, cwd: &str, args: &[&str], expected: &str) -> Output {
        let out = self.invoke(cwd, args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            matches!(out.status.code(), Some(1 | 2))
                && err.contains(expected)
                && !err.contains("panicked"),
            "{cwd} {args:?}: expected {expected}, got {err}"
        );
        out
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn workspace_fixture(t: &Scratch) {
    t.write("levy.toml", "[workspace]\nmembers = [\"packages/*\"]\n");
    t.write(
        "packages/math/levy.toml",
        "[package]\nname = \"math\"\nversion = \"0.1.0\"\nkind = \"lib\"\nentry = \"src/lib.levy\"\n",
    );
    t.write(
        "packages/math/src/lib.levy",
        "pub pure fn add(a: i32, b: i32) -> i32 { return a + b; }\n",
    );
    t.write(
        "packages/math/tests/add.levy",
        "import src::lib as math;\nfn main() { assert math::add(2, 2) == 4; }\n",
    );
    t.write(
        "packages/app/levy.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nkind = \"bin\"\nentry = \"src/main.levy\"\n\n[dependencies]\nmath = { path = \"../math\" }\n",
    );
    t.write(
        "packages/app/src/main.levy",
        "import math;\nimport std::io;\nfn main() { io::println(str(math::add(40, 2))); }\n",
    );
    t.write("packages/app/marker.txt", "app-marker\n");
    t.write(
        "packages/app/tests/cwd.levy",
        "import std::io;\nimport std::str;\nfn main() {\n    match io::read_file(\"marker.txt\") {\n        Ok(data) => { let same = str::eq(data[..], \"app-marker\\n\"); assert same; },\n        Err(_) => { assert false; },\n    }\n}\n",
    );
    t.write(
        "packages/app/tests/nested/integration.levy",
        "import math;\nimport std::io;\nfn main() {\n    let sum = math::add(20, 22);\n    assert sum == 42;\n    io::println(\"integration-ok\");\n}\n",
    );
    t.write("packages/app/tests/ignore.txt", "not a Levy test\n");
}

#[test]
fn workspace_discovers_members_and_runs_each_package_tests() {
    let t = Scratch::new("members");
    workspace_fixture(&t);

    let out = t.ok(".", &["test"]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stdout, "integration-ok\n");
    assert!(
        stderr.contains("test app tests/cwd.levy ... ok"),
        "{stderr}"
    );
    assert!(
        stderr.contains("test app tests/nested/integration.levy ... ok"),
        "{stderr}"
    );
    assert!(
        stderr.contains("test math tests/add.levy ... ok"),
        "{stderr}"
    );
    assert!(
        stderr.contains("test result: ok. 3 passed; 0 failed; 3 total"),
        "{stderr}"
    );
    assert!(!stderr.contains("ignore.txt"), "{stderr}");

    let out = t.ok(".", &["test", "-p", "math"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("test math tests/add.levy ... ok"),
        "{stderr}"
    );
    assert!(!stderr.contains("test app "), "{stderr}");
    assert!(
        stderr.contains("test result: ok. 1 passed; 0 failed; 1 total"),
        "{stderr}"
    );

    let out = t.ok(".", &["test", "--package=app", "-p", "math"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("test app tests/cwd.levy ... ok"),
        "{stderr}"
    );
    assert!(
        stderr.contains("test math tests/add.levy ... ok"),
        "{stderr}"
    );
    assert!(stderr.contains("3 passed; 0 failed; 3 total"), "{stderr}");

    let out = t.ok(".", &["test", "packages/app"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("test app tests/cwd.levy ... ok"),
        "{stderr}"
    );
    assert!(!stderr.contains("test math "), "{stderr}");
    assert!(stderr.contains("2 passed; 0 failed; 2 total"), "{stderr}");

    let out = t.ok(".", &["test", "packages/app/tests/nested/integration.levy"]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stdout, "integration-ok\n");
    assert!(
        stderr.contains("test app tests/nested/integration.levy ... ok"),
        "{stderr}"
    );
    assert!(stderr.contains("1 passed; 0 failed; 1 total"), "{stderr}");

    let out = t.ok("packages/app/src", &["test"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("test app tests/cwd.levy ... ok"),
        "{stderr}"
    );
    assert!(!stderr.contains("test math "), "{stderr}");
    assert!(stderr.contains("2 passed; 0 failed; 2 total"), "{stderr}");

    t.ok(".", &["run", "packages/app"]);
    t.fails(
        ".",
        &["test", "-p", "missing"],
        "workspace has no package `missing`",
    );
    t.fails(
        "packages/app",
        &["test", "-p", "math"],
        "requires a `[workspace]`",
    );
    t.fails(".", &["check"], "workspace root has no `[package]`");
    t.fails(
        ".",
        &["test", "-p", "math", "packages/app/tests/cwd.levy"],
        "`--package` cannot be combined",
    );
    t.fails(".", &["test", "-o", "out"], "not supported by `levyc test`");
}

#[test]
fn workspace_root_may_also_be_a_package() {
    let t = Scratch::new("rootpkg");
    t.write(
        "levy.toml",
        "[package]\nname = \"rootpkg\"\nversion = \"0.1.0\"\nkind = \"bin\"\nentry = \"src/main.levy\"\n\n[workspace]\nmembers = [\"libs/*\", \"apps/*\"]\n\n[dependencies]\nutil = { path = \"libs/util\" }\n",
    );
    t.write(
        "src/main.levy",
        "import util;\nimport std::io;\nfn main() { io::println(str(util::twice(42))); }\n",
    );
    t.write(
        "tests/root.levy",
        "import util;\nfn main() { assert util::twice(21) == 42; }\n",
    );
    t.write(
        "libs/util/levy.toml",
        "[package]\nname = \"util\"\nversion = \"0.1.0\"\nkind = \"lib\"\nentry = \"src/lib.levy\"\n",
    );
    t.write(
        "libs/util/src/lib.levy",
        "pub pure fn twice(x: i32) -> i32 { return x * 2; }\n",
    );
    t.write(
        "libs/util/tests/twice.levy",
        "import src::lib as util;\nfn main() { assert util::twice(3) == 6; }\n",
    );
    t.write(
        "apps/cli/levy.toml",
        "[package]\nname = \"cli\"\nversion = \"0.1.0\"\nkind = \"bin\"\nentry = \"src/main.levy\"\n\n[dependencies]\nutil = { path = \"../../libs/util\" }\n",
    );
    t.write(
        "apps/cli/src/main.levy",
        "import util;\nimport std::io;\nfn main() { io::println(str(util::twice(1))); }\n",
    );
    t.write(
        "apps/cli/tests/cli.levy",
        "import util;\nfn main() { assert util::twice(4) == 8; }\n",
    );

    let out = t.ok(".", &["test"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("test rootpkg tests/root.levy ... ok"),
        "{stderr}"
    );
    assert!(
        stderr.contains("test util tests/twice.levy ... ok"),
        "{stderr}"
    );
    assert!(
        stderr.contains("test cli tests/cli.levy ... ok"),
        "{stderr}"
    );
    assert!(stderr.contains("3 passed; 0 failed; 3 total"), "{stderr}");
    let out = t.ok(".", &["run"]);
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "84\n");
    t.ok(".", &["check"]);
}

#[test]
fn test_continues_after_compile_and_runtime_failures() {
    let t = Scratch::new("failures");
    t.write("levy.toml", "[workspace]\nmembers = [\"packages/*\"]\n");
    t.write(
        "packages/a_fail/levy.toml",
        "[package]\nname = \"a_fail\"\nversion = \"0.1.0\"\n",
    );
    t.write("packages/a_fail/src/main.levy", "fn main() {}\n");
    t.write(
        "packages/a_fail/tests/fail.levy",
        "fn main() { let x = 1; assert x == 2; }\n",
    );
    t.write(
        "packages/b_good/levy.toml",
        "[package]\nname = \"b_good\"\nversion = \"0.1.0\"\n",
    );
    t.write("packages/b_good/src/main.levy", "fn main() {}\n");
    t.write("packages/b_good/tests/pass.levy", "fn main() {}\n");
    t.write(
        "packages/c_broken/levy.toml",
        "[package]\nname = \"c_broken\"\nversion = \"0.1.0\"\n",
    );
    t.write("packages/c_broken/src/main.levy", "fn main() {}\n");
    t.write(
        "packages/c_broken/tests/bad.levy",
        "fn main() { let x: i32 = \"bad\"; }\n",
    );
    t.write("packages/c_broken/tests/good.levy", "fn main() {}\n");

    let out = t.fails(".", &["test"], "test result: FAILED");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("test a_fail tests/fail.levy ... FAILED"),
        "{stderr}"
    );
    assert!(
        stderr.contains("test b_good tests/pass.levy ... ok"),
        "{stderr}"
    );
    assert!(
        stderr.contains("test c_broken tests/bad.levy ... FAILED"),
        "{stderr}"
    );
    assert!(
        stderr.contains("test c_broken tests/good.levy ... ok"),
        "{stderr}"
    );
    assert!(stderr.contains("2 passed; 2 failed; 4 total"), "{stderr}");
    assert!(stderr.contains("error[E1004]"), "{stderr}");
}

#[test]
fn test_forwards_profile_and_contract_flags() {
    let t = Scratch::new("flags");
    t.write("levy.toml", "[workspace]\nmembers = [\"pkg\"]\n");
    t.write(
        "pkg/levy.toml",
        "[package]\nname = \"pkg\"\nversion = \"0.1.0\"\n\n[profile.release]\ncontracts = \"off\"\n",
    );
    t.write("pkg/src/main.levy", "fn main() {}\n");
    t.write(
        "pkg/tests/contract.levy",
        "fn positive(x: i32) -> i32 requires x > 0 { return x; }\nfn main() { let value = positive(0); if value == 0 { return; } }\n",
    );
    t.fails(".", &["test"], "test pkg tests/contract.levy ... FAILED");
    let out = t.ok(".", &["test", "--contracts=off"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("test pkg tests/contract.levy ... ok"),
        "{stderr}"
    );
    let out = t.ok(".", &["test", "--release"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("test pkg tests/contract.levy ... ok"),
        "{stderr}"
    );
    let out = t.fails(
        ".",
        &["test", "--contracts=full", "--release"],
        "test pkg tests/contract.levy ... FAILED",
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("blame: caller"), "{stderr}");
    t.fails(
        ".",
        &["check", "-p", "pkg"],
        "`--package` is only supported by `levyc test`",
    );
}

#[test]
fn invalid_workspace_manifests_are_diagnosed() {
    let t = Scratch::new("invalid");
    for (text, expected) in [
        ("[workspace]\n", "workspace table requires `members"),
        (
            "[workspace]\nmembers = [\"a\" \"b\"]\n",
            "expected `,` or `]`",
        ),
        ("[workspace]\nmembers = [1]\n", "expected a quoted string"),
        (
            "[workspace]\nmembers = [\"a\"]\nmembers = [\"b\"]\n",
            "duplicate key",
        ),
        ("[workspace]\nunknown = [\"a\"]\n", "unknown key"),
        (
            "[workspace]\nmembers = [\"../outside\"]\n",
            "relative to the workspace root",
        ),
        (
            "[workspace]\nmembers = [\"/absolute\"]\n",
            "relative to the workspace root",
        ),
        (
            "[workspace]\nmembers = [\"missing\"]\n",
            "workspace member `missing` not found",
        ),
        (
            "[workspace]\nmembers = [\"packages/*\"]\n",
            "matched no packages",
        ),
    ] {
        t.write("levy.toml", text);
        t.fails(".", &["test"], expected);
    }

    t.write("levy.toml", "[workspace]\nmembers = [\"nested\"]\n");
    t.write("nested/levy.toml", "[workspace]\nmembers = []\n");
    t.fails(".", &["test"], "nested workspaces are not supported");

    t.write("levy.toml", "[workspace]\nmembers = [\"packages/*\"]\n");
    t.write(
        "packages/a/levy.toml",
        "[package]\nname = \"same\"\nversion = \"0.1.0\"\n",
    );
    t.write(
        "packages/b/levy.toml",
        "[package]\nname = \"same\"\nversion = \"0.1.0\"\n",
    );
    t.fails(".", &["test"], "duplicate workspace package name `same`");

    t.write("levy.toml", "[workspace]\nmembers = [\"pkg\"]\n");
    fs::create_dir_all(t.0.join("pkg")).unwrap();
    t.fails(".", &["test"], "workspace member `pkg` not found");

    t.write("levy.toml", "[workspace]\nmembers = [\"pkg\", \"pkg\"]\n");
    t.write(
        "pkg/levy.toml",
        "[package]\nname = \"pkg\"\nversion = \"0.1.0\"\n",
    );
    t.ok(".", &["test"]);
}
