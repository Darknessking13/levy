use levy_sema::project::valid_name;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn write_new(path: &Path, contents: &str) -> Result<(), String> {
    let mut file = fs::File::create_new(path).map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(contents.as_bytes()).map_err(|e| {
        let _ = fs::remove_file(path);
        format!("{}: {e}", path.display())
    })
}

pub fn create(args: &[String]) -> Result<(), String> {
    let mut dir = None;
    let mut name = None;
    let mut library = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--lib" => library = true,
            "--name" if name.is_none() => {
                name = Some(args.next().ok_or("--name expects a package name")?.as_str())
            }
            s if !s.starts_with('-') && dir.is_none() => dir = Some(PathBuf::from(s)),
            _ => return Err(format!("unexpected init argument `{arg}`")),
        }
    }
    let dir = dir.unwrap_or_else(|| PathBuf::from("."));
    let absolute = std::path::absolute(&dir).map_err(|e| e.to_string())?;
    let name = name
        .or_else(|| absolute.file_name()?.to_str())
        .unwrap_or("");
    if !valid_name(name) {
        return Err("invalid package name; pass --name with letters, digits, '-' or '_'".into());
    }
    let (entry, source) = if library {
        ("src/lib.levy", "pub fn answer() -> i32 { 42 }\n")
    } else {
        (
            "src/main.levy",
            "import std::io;\n\nfn main() {\n    io::println(\"Hello, Levy!\");\n}\n",
        )
    };
    let manifest = dir.join("levy.toml");
    let file = dir.join(entry);
    for path in [&manifest, &file] {
        if path.symlink_metadata().is_ok() {
            return Err(format!("refusing to overwrite `{}`", path.display()));
        }
    }
    fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
    let kind = if library { "lib" } else { "bin" };
    let text = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nkind = \"{kind}\"\nentry = \"{entry}\"\n\n[dependencies]\n");
    write_new(&manifest, &text)?;
    if let Err(e) = write_new(&file, source) {
        let _ = fs::remove_file(manifest);
        return Err(e);
    }
    eprintln!("created `{name}` in {}", dir.display());
    Ok(())
}
