//! levyc — command-line driver for the Levy compiler.

use levy_codegen_c::{generate, CodegenOptions, ContractMode};
use levy_diag::{render_all, Diagnostic, Severity, SourceMap, Span};
use levy_ir::{dump_ir, lower};
use levy_lexer::lex;
use levy_parser::parse;
use levy_sema::analyze_with_root;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

mod header;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    Check,
    Build,
    Run,
}

struct Options {
    cmd: Cmd,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    release: bool,
    contracts: ContractMode,
    contracts_explicit: bool,
    root: Option<PathBuf>,
    emit_tokens: bool,
    emit_token_spans: bool,
    emit_ast: bool,
    emit_ir: bool,
    emit_c: bool,
    header: Option<PathBuf>,
}

fn usage() -> &'static str {
    "usage: levyc <check|build|run> <file.levy> [options]\n       levyc --explain CODE\n  build options: -o <out> [--release] [--contracts=off|requires|full] [--root <dir>]\n  debug: --emit-tokens --emit-token-spans --emit-ast --emit-ir --emit-c"
}

fn parse_args() -> Result<Options, i32> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("{}", usage());
        return Err(2);
    }
    let cmd = match args[0].as_str() {
        "--explain" => {
            if args.len() == 2 {
                for (i, &(code, text)) in levy_diag::SPEC_DIAGNOSTICS.iter().enumerate() {
                    if args[1] == code {
                        println!("{code} (§11.{}): {text}", i + 1);
                        return Err(0);
                    }
                }
            }
            eprintln!("expected a diagnostic code from §11, e.g. levyc --explain E0302");
            return Err(2);
        }
        "check" => Cmd::Check,
        "build" => Cmd::Build,
        "run" => Cmd::Run,
        "-h" | "--help" => {
            println!("{}", usage());
            return Err(0);
        }
        other => {
            eprintln!("error: unknown subcommand `{}`\n{}", other, usage());
            return Err(2);
        }
    };
    let mut opts = Options {
        cmd,
        input: None,
        output: None,
        release: false,
        contracts: ContractMode::Full,
        contracts_explicit: false,
        root: None,
        emit_tokens: false,
        emit_token_spans: false,
        emit_ast: false,
        emit_ir: false,
        emit_c: false,
        header: None,
    };
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-o" | "--output" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: `{}` expects a path", a);
                    return Err(2);
                }
                opts.output = Some(PathBuf::from(&args[i]));
            }
            "--release" => opts.release = true,
            "--root" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: `--root` expects a directory");
                    return Err(2);
                }
                opts.root = Some(PathBuf::from(&args[i]));
            }
            "--header" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: `--header` expects a path");
                    return Err(2);
                }
                opts.header = Some(PathBuf::from(&args[i]));
            }
            other if other.starts_with("--header=") => {
                opts.header = Some(PathBuf::from(&other["--header=".len()..]));
            }
            "--emit-tokens" => opts.emit_tokens = true,
            "--emit-token-spans" => opts.emit_token_spans = true,
            "--emit-ast" => opts.emit_ast = true,
            "--emit-ir" => opts.emit_ir = true,
            "--emit-c" => opts.emit_c = true,
            other if other.starts_with("--contracts=") => {
                let mode = &other["--contracts=".len()..];
                opts.contracts_explicit = true;
                opts.contracts = match mode {
                    "off" => ContractMode::Off,
                    "requires" => ContractMode::Requires,
                    "full" => ContractMode::Full,
                    "prove" => {
                        eprintln!("error[E0809]: contract mode `prove` requires the v2 verifier");
                        return Err(1);
                    }
                    _ => {
                        eprintln!(
                            "error: unknown contract mode `{}` (expected off, requires, full, prove)",
                            mode
                        );
                        return Err(2);
                    }
                };
            }
            other if other.starts_with('-') => {
                eprintln!("error: unknown option `{}`\n{}", other, usage());
                return Err(2);
            }
            other => {
                if opts.input.is_some() {
                    eprintln!("error: multiple input files given (`{}`)", other);
                    return Err(2);
                }
                opts.input = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    if opts.input.is_none() {
        eprintln!("error: missing input file\n{}", usage());
        return Err(2);
    }
    // Author decision: debug builds default to full contracts, release builds
    // default to requires; an explicit --contracts flag always wins.
    if !opts.contracts_explicit {
        opts.contracts = if opts.release { ContractMode::Requires } else { ContractMode::Full };
    }
    Ok(opts)
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(0) => return ExitCode::SUCCESS,
        Err(n) => return ExitCode::from(n as u8),
    };
    match run_compiler(&opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code as u8),
    }
}

fn print_diags(diags: &[Diagnostic], sm: &SourceMap) -> bool {
    if diags.is_empty() {
        return false;
    }
    eprint!("{}", render_all(diags, sm));
    diags.iter().any(|d| d.severity == Severity::Error)
}

fn run_compiler(opts: &Options) -> Result<(), i32> {
    let path = opts.input.as_ref().unwrap();
    let src = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error[E1000]: cannot read `{}`: {}", path.display(), e);
            return Err(1);
        }
    };
    let mut sm = SourceMap::new();
    let name = path.display().to_string();
    let sid = sm.add_file_with_path(name, path.clone(), &src);

    let src = &sm.file(sid).unwrap().src;
    let lexed = lex(sid, src);
    if opts.emit_token_spans {
        // Lexer-only protocol for differential testing, including fragments
        // which are valid token streams but not complete programs.
        for t in &lexed.tokens {
            println!("{}\t{}\t{}", t.kind.describe(), t.span.start, t.span.end);
        }
        for d in &lexed.diagnostics {
            eprintln!("{}\t{}\t{}", d.code, d.span.start, d.span.end);
        }
        return if lexed.diagnostics.is_empty() { Ok(()) } else { Err(1) };
    }
    if opts.emit_tokens {
        for t in &lexed.tokens {
            let text = &sm.file(sid).map(|f| f.text(t.span)).unwrap_or("");
            println!("{:?}\t{}\t@{}", t.kind, text.escape_debug(), t.span.start);
        }
    }
    if print_diags(&lexed.diagnostics, &sm) {
        return Err(1);
    }
    let parsed = parse(sid, src, &lexed.tokens);
    if opts.emit_ast {
        println!("{}", levy_ast::dump_ast(&parsed.ast));
    }
    if print_diags(&parsed.diagnostics, &sm) {
        return Err(1);
    }
    // For debug output other than --emit-c we stop before codegen being required.
    if opts.emit_tokens || opts.emit_ast {
        return Ok(());
    }
    let checked = analyze_with_root(path, &mut sm, opts.root.as_deref());
    if print_diags(&checked.diagnostics, &sm) || checked.has_errors() {
        return Err(1);
    }
    let analysis_diags = levy_analysis::analyze_checked(&checked);
    if print_diags(&analysis_diags, &sm) {
        return Err(1);
    }
    let (ir, ir_diags) = lower(&checked);
    if print_diags(&ir_diags, &sm) || !ir_diags.is_empty() {
        return Err(1);
    }
    if let Some(hpath) = &opts.header {
        let hdr = header::generate_header(&checked, &ir);
        if let Err(e) = fs::write(hpath, hdr) {
            eprintln!(
                "error[E0902]: cannot write header `{}`: {}",
                hpath.display(),
                e
            );
            return Err(1);
        }
    }
    if opts.emit_ir {
        println!("{}", dump_ir(&ir));
        return Ok(());
    }
    let cg_opts = CodegenOptions {
        release: opts.release,
        contract_mode: opts.contracts,
    };
    let c_src = match generate(&ir, &sm, cg_opts) {
        Ok(s) => s,
        Err(diags) => {
            print_diags(&diags, &sm);
            return Err(1);
        }
    };
    if opts.emit_c {
        print!("{}", c_src);
        return Ok(());
    }
    if opts.cmd == Cmd::Check {
        return Ok(());
    }

    let out_path = match opts.cmd {
        Cmd::Build => opts
            .output
            .clone()
            .unwrap_or_else(|| PathBuf::from("a.out")),
        Cmd::Run => temp_exe_path(),
        Cmd::Check => unreachable!(),
    };
    compile_c(&c_src, &out_path, opts.release, &ir.link_libraries())?;
    if opts.cmd == Cmd::Build {
        eprintln!("built {}", out_path.display());
        return Ok(());
    }
    let status = Command::new(&out_path).status();
    let _ = fs::remove_file(&out_path);
    match status {
        Ok(st) => match st.code() {
            Some(0) => Ok(()),
            Some(c) => Err(c),
            None => Err(1),
        },
        Err(e) => {
            eprintln!("error[E0903]: failed to run `{}`: {}", out_path.display(), e);
            Err(1)
        }
    }
}

fn temp_exe_path() -> PathBuf {
    let dir = if Path::new("/tmp/opencode").is_dir() {
        PathBuf::from("/tmp/opencode")
    } else {
        env::temp_dir()
    };
    dir.join(format!("levy-run-{}-{}", std::process::id(), unique_suffix()))
}

fn unique_suffix() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn runtime_dir() -> PathBuf {
    if let Ok(p) = env::var("LEVY_RUNTIME_DIR") {
        return PathBuf::from(p);
    }
    let manifest_runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime");
    if manifest_runtime.join("levy_rt.h").is_file() {
        return manifest_runtime;
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in [dir.join("runtime"), dir.join("../runtime"), dir.join("../../runtime")] {
                if cand.join("levy_rt.h").is_file() {
                    return cand;
                }
            }
        }
    }
    PathBuf::from("runtime")
}

fn find_c_compiler(release: bool) -> Option<String> {
    let mut candidates: Vec<&str> = Vec::new();
    if !release {
        candidates.push("tcc");
    }
    candidates.extend(["cc", "gcc", "clang", "tcc"]);
    for c in candidates {
        if command_exists(c) {
            return Some(c.to_string());
        }
    }
    None
}

fn command_exists(name: &str) -> bool {
    match Command::new(name).arg("--version").output() {
        Ok(_) => true,
        Err(_) => env::var_os("PATH")
            .map(|paths| {
                env::split_paths(&paths).any(|p| p.join(name).is_file())
            })
            .unwrap_or(false),
    }
}

fn library_link_arg(lib: &str) -> Option<String> {
    let l = lib.trim();
    if l.is_empty() || l == "c" || l == "libc" {
        return None;
    }
    if l.contains('/') || l.contains('\\')
        || l.ends_with(".a")
        || l.ends_with(".so")
        || l.ends_with(".dylib")
        || l.ends_with(".dll")
    {
        return Some(l.to_string());
    }
    Some(format!("-l{}", l))
}

fn compile_c(c_src: &str, out: &Path, release: bool, libs: &[String]) -> Result<(), i32> {
    let cc = find_c_compiler(release).ok_or_else(|| {
        eprintln!(
            "error[E0901]: no C compiler found (looked for tcc, cc, gcc, clang); install one or set PATH"
        );
        1
    })?;
    let base = if Path::new("/tmp/opencode").is_dir() {
        PathBuf::from("/tmp/opencode")
    } else {
        env::temp_dir()
    };
    let stem = format!("levy-gen-{}-{}", std::process::id(), unique_suffix());
    let c_path = base.join(format!("{}.c", stem));
    if let Err(e) = fs::write(&c_path, c_src) {
        eprintln!("error[E0902]: cannot write temporary C file `{}`: {}", c_path.display(), e);
        return Err(1);
    }
    let rt_dir = runtime_dir();
    let mut cmd = Command::new(&cc);
    cmd.arg("-std=c11");
    cmd.args(["-Wall", "-Wextra", "-Werror"]);
    if release {
        cmd.arg("-O2");
    } else {
        cmd.arg("-O0");
        cmd.arg("-g");
    }
    cmd.arg("-I").arg(&rt_dir);
    cmd.arg(&c_path);
    cmd.arg(rt_dir.join("levy_rt.c"));
    cmd.arg(rt_dir.join("levy_contract.c"));
    let mut link_flags: Vec<String> = Vec::new();
    for lib in libs {
        if let Some(flag) = library_link_arg(lib) {
            if !link_flags.contains(&flag) {
                link_flags.push(flag);
            }
        }
    }
    if !link_flags.iter().any(|f| f == "-pthread") {
        link_flags.push("-pthread".to_string());
    }
    if !link_flags.iter().any(|f| f == "-lm") {
        link_flags.push("-lm".to_string());
    }
    cmd.args(&link_flags);
    cmd.arg("-o").arg(out);
    let result = cmd.output();
    let _ = fs::remove_file(&c_path);
    match result {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let stderr = String::from_utf8_lossy(&o.stderr);
            eprintln!("error[E0904]: C compiler `{}` failed:", cc);
            eprintln!("{}", stderr.trim_end());
            Err(1)
        }
        Err(e) => {
            eprintln!("error[E0901]: failed to invoke C compiler `{}`: {}", cc, e);
            Err(1)
        }
    }
}

#[allow(dead_code)]
fn _span_unused(_: Span) {}
