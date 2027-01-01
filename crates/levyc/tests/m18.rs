use std::path::Path;
use std::process::Command;

#[test]
fn bootstrap_lexer_matches_rust_under_sanitizers() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = root.join(format!("target/bootstrap-test-{}", std::process::id()));
    let result = Command::new("python3")
        .current_dir(root)
        .args(["tools/bootstrap.py", "--levyc", env!("CARGO_BIN_EXE_levyc")])
        .args(["--sanitize", "--out"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    std::fs::remove_dir_all(dir).unwrap();
}
