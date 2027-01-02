//! levyc — command-line driver for the Levy compiler.

use levy_codegen_c::{generate, CodegenOptions, ContractMode};
use levy_diag::{render_all, Diagnostic, Severity, SourceMap, Span};
use levy_ir::{dump_ir, lower};
use levy_lexer::lex;
use levy_parser::parse;
use levy_sema::analyze_project;
use levy_sema::project::{Manifest, Profile, Project, Workspace};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

mod header;
mod init;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    Check,
    Build,
    Run,
    Test,
}

#[derive(Clone)]
struct Options {
    cmd: Cmd,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    release: bool,
    opt_level: u8,
    library: bool,
    contracts: ContractMode,
    contracts_explicit: bool,
    root: Option<PathBuf>,
    emit_tokens: bool,
    emit_token_spans: bool,
    emit_ast: bool,
    emit_ir: bool,
    emit_c: bool,
    header: Option<PathBuf>,
    packages: Vec<String>,
    run_cwd: Option<PathBuf>,
}

fn usage() -> &'static str {
    "usage: levyc <check|build|run|test> [file.levy|directory] [options]\n       levyc init [directory] [--name NAME] [--lib]\n       levyc --explain CODE\n  default input: nearest levy.toml project\n  build options: -o <out> [--release|--profile debug|release] [--contracts=off|requires|full] [--root <dir>] [--header <file>]\n  test options: [file.levy|directory|levy.toml] [--release|--profile debug|release] [--contracts=off|requires|full] [--root <dir>] [-p|--package NAME]\n  debug: --emit-tokens --emit-token-spans --emit-ast --emit-ir --emit-c"
}

fn parse_args() -> Result<(Options, Option<Profile>), i32> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("{}", usage());
        return Err(2);
    }
    let cmd = match args[0].as_str() {
        "init" => {
            return Err(match init::create(&args[1..]) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("error[E0905]: {e}");
                    2
                }
            })
        }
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
        "test" => Cmd::Test,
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
        opt_level: 0,
        library: false,
        contracts: ContractMode::Full,
        contracts_explicit: false,
        root: None,
        emit_tokens: false,
        emit_token_spans: false,
        emit_ast: false,
        emit_ir: false,
        emit_c: false,
        header: None,
        packages: Vec::new(),
        run_cwd: None,
    };
    let mut selected = None;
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
            _ if a.starts_with("--profile=") || a == "--profile" || a == "--release" => {
                let value = if a == "--release" {
                    "release"
                } else if let Some(p) = a.strip_prefix("--profile=") {
                    p
                } else {
                    i += 1;
                    args.get(i).map(String::as_str).unwrap_or("")
                };
                let profile = Profile::parse(value).map_err(|e| {
                    eprintln!("error: {e}");
                    2
                })?;
                if selected.replace(profile).is_some() {
                    eprintln!("error: specify only one of --profile or --release");
                    return Err(2);
                }
            }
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
            "-p" | "--package" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: `{}` expects a package name", a);
                    return Err(2);
                }
                opts.packages.push(args[i].clone());
            }
            other if other.starts_with("--package=") => {
                let name = &other["--package=".len()..];
                if name.is_empty() {
                    eprintln!("error: `--package` expects a package name");
                    return Err(2);
                }
                opts.packages.push(name.to_string());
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
    if !opts.packages.is_empty() && opts.cmd != Cmd::Test {
        eprintln!("error: `--package` is only supported by `levyc test`");
        return Err(2);
    }
    if opts.cmd == Cmd::Test
        && (opts.output.is_some()
            || opts.header.is_some()
            || opts.emit_tokens
            || opts.emit_token_spans
            || opts.emit_ast
            || opts.emit_ir
            || opts.emit_c)
    {
        eprintln!("error: `-o`, `--header` and `--emit-*` are not supported by `levyc test`");
        return Err(2);
    }
    Ok((opts, selected))
}

fn configure(opts: &mut Options, selected: Option<Profile>) -> Result<Project, i32> {
    if opts
        .input
        .as_ref()
        .is_some_and(|p| p.is_dir() || p.file_name().is_some_and(|s| s == "levy.toml"))
    {
        if opts.root.is_some() {
            eprintln!("error: a project path and --root cannot be combined");
            return Err(2);
        }
        let mut path = opts.input.take().unwrap();
        if !path.is_dir() {
            path.pop();
            if path.as_os_str().is_empty() {
                path.push(".");
            }
        }
        opts.root = Some(path);
    }
    let project_build = opts.input.is_none();
    let project = Project::discover(opts.input.as_deref(), opts.root.as_deref())
        .map_err(|e| report_project_error(&e))?;
    let package = project.primary();
    let defaults = Manifest::default();
    let config = package.manifest.as_ref().unwrap_or(&defaults);
    let profile = selected.or(config.profile).unwrap_or(Profile::Debug);
    apply_profile_settings(opts, selected, config);
    let settings = if opts.release {
        &config.release
    } else {
        &config.debug
    };
    if project_build {
        opts.input = Some(package.entry());
        opts.library = config.library;
    } else if config.library {
        opts.library = opts
            .input
            .as_ref()
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|source| {
                package
                    .entry()
                    .canonicalize()
                    .is_ok_and(|entry| entry == source)
            });
    }
    if opts.cmd == Cmd::Run && opts.library {
        eprintln!("error[E0906]: cannot run a library; use `levyc check` or `levyc build`");
        return Err(1);
    }
    if opts.cmd == Cmd::Build && opts.output.is_none() && project_build {
        let name = config.name.as_deref().unwrap_or("app");
        let basename = if opts.library {
            format!("{name}.o")
        } else {
            name.to_string()
        };
        let output = settings
            .output
            .as_ref()
            .or(config.build.output.as_ref())
            .cloned()
            .unwrap_or_else(|| Path::new("build").join(profile.name()).join(basename));
        opts.output = Some(package.root.join(output));
    }
    Ok(project)
}

fn report_project_error(error: &levy_sema::project::ProjectError) -> i32 {
    eprintln!("error[{}]: {}", error.code, error.message);
    if error.code == "E0809" {
        1
    } else {
        2
    }
}

fn apply_profile_settings(opts: &mut Options, selected: Option<Profile>, config: &Manifest) {
    let profile = selected.or(config.profile).unwrap_or(Profile::Debug);
    opts.release = profile == Profile::Release;
    let settings = if opts.release {
        &config.release
    } else {
        &config.debug
    };
    opts.opt_level = settings
        .opt_level
        .or(config.build.opt_level)
        .unwrap_or(if opts.release { 2 } else { 0 });
    if !opts.contracts_explicit {
        opts.contracts = match settings
            .contracts
            .as_deref()
            .or(config.build.contracts.as_deref())
        {
            Some("off") => ContractMode::Off,
            Some("requires") => ContractMode::Requires,
            Some("full") => ContractMode::Full,
            _ if opts.release => ContractMode::Requires,
            _ => ContractMode::Full,
        };
    }
}

fn main() -> ExitCode {
    let (mut opts, selected) = match parse_args() {
        Ok(o) => o,
        Err(0) => return ExitCode::SUCCESS,
        Err(n) => return ExitCode::from(n as u8),
    };
    if opts.cmd == Cmd::Test {
        return run_test_driver(&mut opts, selected);
    }
    let project = match configure(&mut opts, selected) {
        Ok(project) => project,
        Err(code) => return ExitCode::from(code as u8),
    };
    match run_compiler(&opts, &project) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code as u8),
    }
}

struct TestJob {
    package_name: String,
    package_root: PathBuf,
    project: Project,
    tests: Vec<PathBuf>,
}

fn run_test_driver(opts: &mut Options, selected: Option<Profile>) -> ExitCode {
    match run_tests(opts, selected) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(1),
        Err(code) => ExitCode::from(code as u8),
    }
}

fn package_display_name(root: &Path, manifest: Option<&Manifest>) -> String {
    manifest
        .and_then(|config| config.name.clone())
        .or_else(|| {
            root.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "app".into())
}

fn discover_tests(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut paths = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("levy") {
                out.push(path);
            }
        }
    }
    let mut tests = Vec::new();
    let dir = root.join("tests");
    if dir.is_dir() {
        walk(&dir, &mut tests);
    }
    tests.sort();
    tests
}

fn run_tests(opts: &mut Options, selected: Option<Profile>) -> Result<usize, i32> {
    if opts
        .input
        .as_ref()
        .is_some_and(|p| p.is_dir() || p.file_name().is_some_and(|s| s == "levy.toml"))
    {
        if opts.root.is_some() {
            eprintln!("error: a project path and --root cannot be combined");
            return Err(2);
        }
        let mut path = opts.input.take().unwrap();
        if !path.is_dir() {
            path.pop();
            if path.as_os_str().is_empty() {
                path.push(".");
            }
        }
        opts.root = Some(path);
    }
    if opts.input.is_some() {
        if !opts.packages.is_empty() {
            eprintln!("error: `--package` cannot be combined with an explicit test file");
            return Err(2);
        }
        let project = Project::discover(opts.input.as_deref(), opts.root.as_deref())
            .map_err(|e| report_project_error(&e))?;
        let root = project.primary().root.clone();
        let name = package_display_name(&root, project.primary().manifest.as_ref());
        let input = opts.input.as_ref().unwrap();
        let test_file = input.canonicalize().unwrap_or_else(|_| input.clone());
        return run_test_jobs(
            opts,
            selected,
            vec![TestJob {
                package_name: name,
                package_root: root,
                project,
                tests: vec![test_file],
            }],
        );
    }
    let root_dir = match &opts.root {
        Some(root) => root.clone(),
        None => {
            let cwd = env::current_dir().map_err(|e| {
                eprintln!("error[E0905]: {e}");
                2
            })?;
            cwd.ancestors()
                .find(|path| path.join("levy.toml").is_file())
                .map(Path::to_path_buf)
                .ok_or_else(|| {
                    eprintln!(
                        "error[E0905]: no levy.toml found; run `levyc init` or specify a directory"
                    );
                    2
                })?
        }
    };
    let manifest_path = root_dir.join("levy.toml");
    if !manifest_path.is_file() {
        eprintln!(
            "error[E0905]: no levy.toml found at `{}`",
            manifest_path.display()
        );
        return Err(2);
    }
    let root_manifest = Manifest::load(&manifest_path).map_err(|e| report_project_error(&e))?;
    let mut jobs = Vec::new();
    if root_manifest.is_workspace() {
        let workspace = Workspace::discover(&root_dir).map_err(|e| report_project_error(&e))?;
        let selected_members = if opts.packages.is_empty() {
            workspace.members.iter().collect::<Vec<_>>()
        } else {
            let mut selected = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for name in &opts.packages {
                if !seen.insert(name.as_str()) {
                    continue;
                }
                let Some(member) = workspace.members.iter().find(|member| &member.name == name)
                else {
                    eprintln!("error[E0905]: workspace has no package `{name}`");
                    return Err(2);
                };
                selected.push(member);
            }
            selected
        };
        for member in selected_members {
            let project = Project::discover(None, Some(&member.root))
                .map_err(|e| report_project_error(&e))?;
            let package_root = project.primary().root.clone();
            let tests = discover_tests(&package_root);
            jobs.push(TestJob {
                package_name: member.name.clone(),
                package_root,
                project,
                tests,
            });
        }
    } else {
        if !opts.packages.is_empty() {
            eprintln!("error: `--package` requires a `[workspace]` root manifest");
            return Err(2);
        }
        let project =
            Project::discover(None, Some(&root_dir)).map_err(|e| report_project_error(&e))?;
        let package_root = project.primary().root.clone();
        let name = package_display_name(&package_root, project.primary().manifest.as_ref());
        let tests = discover_tests(&package_root);
        jobs.push(TestJob {
            package_name: name,
            package_root,
            project,
            tests,
        });
    }
    run_test_jobs(opts, selected, jobs)
}

fn run_test_jobs(
    opts: &Options,
    selected: Option<Profile>,
    jobs: Vec<TestJob>,
) -> Result<usize, i32> {
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut total = 0usize;
    let defaults = Manifest::default();
    for job in jobs {
        let config = job.project.primary().manifest.as_ref().unwrap_or(&defaults);
        for test_file in &job.tests {
            total += 1;
            let mut file_opts = opts.clone();
            file_opts.cmd = Cmd::Run;
            file_opts.input = Some(test_file.clone());
            file_opts.output = None;
            file_opts.library = false;
            file_opts.header = None;
            file_opts.emit_tokens = false;
            file_opts.emit_token_spans = false;
            file_opts.emit_ast = false;
            file_opts.emit_ir = false;
            file_opts.emit_c = false;
            file_opts.run_cwd = Some(job.package_root.clone());
            apply_profile_settings(&mut file_opts, selected, config);
            let relative = test_file
                .strip_prefix(&job.package_root)
                .unwrap_or(test_file)
                .display();
            match run_compiler(&file_opts, &job.project) {
                Ok(()) => {
                    passed += 1;
                    eprintln!("test {} {} ... ok", job.package_name, relative);
                }
                Err(code) => {
                    failed += 1;
                    eprintln!(
                        "test {} {} ... FAILED (exit {})",
                        job.package_name, relative, code
                    );
                }
            }
        }
    }
    eprintln!(
        "test result: {}. {} passed; {} failed; {} total",
        if failed == 0 { "ok" } else { "FAILED" },
        passed,
        failed,
        total
    );
    Ok(failed)
}

fn print_diags(diags: &[Diagnostic], sm: &SourceMap) -> bool {
    if diags.is_empty() {
        return false;
    }
    eprint!("{}", render_all(diags, sm));
    diags.iter().any(|d| d.severity == Severity::Error)
}

fn run_compiler(opts: &Options, project: &Project) -> Result<(), i32> {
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
        return if lexed.diagnostics.is_empty() {
            Ok(())
        } else {
            Err(1)
        };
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
    let checked = analyze_project(path, &mut sm, project);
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
    let emit = if opts.library {
        levy_codegen_c::generate_translation_unit
    } else {
        generate
    };
    let c_src = match emit(&ir, &sm, cg_opts) {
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

    if !opts.library && ir.entry().is_none() {
        eprintln!(
            "error[E0906]: executable requires `fn main()`; use `check --emit-c` for a library"
        );
        return Err(1);
    }

    let out_path = match opts.cmd {
        Cmd::Build => opts
            .output
            .clone()
            .unwrap_or_else(|| PathBuf::from(if opts.library { "a.o" } else { "a.out" })),
        Cmd::Run => temp_exe_path(),
        Cmd::Check | Cmd::Test => unreachable!(),
    };
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| {
            eprintln!("error[E0902]: cannot create `{}`: {e}", parent.display());
            1
        })?;
    }
    compile_c(&c_src, &out_path, opts, &ir.link_libraries())?;
    if opts.cmd == Cmd::Build {
        eprintln!("built {}", out_path.display());
        return Ok(());
    }
    let mut command = Command::new(&out_path);
    if let Some(cwd) = &opts.run_cwd {
        command.current_dir(cwd);
    }
    let status = command.status();
    let _ = fs::remove_file(&out_path);
    match status {
        Ok(st) => match st.code() {
            Some(0) => Ok(()),
            Some(c) => Err(c),
            None => Err(1),
        },
        Err(e) => {
            eprintln!(
                "error[E0903]: failed to run `{}`: {}",
                out_path.display(),
                e
            );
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
    dir.join(format!(
        "levy-run-{}-{}",
        std::process::id(),
        unique_suffix()
    ))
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
            for cand in [
                dir.join("runtime"),
                dir.join("../runtime"),
                dir.join("../../runtime"),
            ] {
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
            .map(|paths| env::split_paths(&paths).any(|p| p.join(name).is_file()))
            .unwrap_or(false),
    }
}

fn library_link_arg(lib: &str) -> Option<String> {
    let l = lib.trim();
    if l.is_empty() || l == "c" || l == "libc" {
        return None;
    }
    if l.contains('/')
        || l.contains('\\')
        || l.ends_with(".a")
        || l.ends_with(".so")
        || l.ends_with(".dylib")
        || l.ends_with(".dll")
    {
        return Some(l.to_string());
    }
    Some(format!("-l{}", l))
}

fn compile_c(c_src: &str, out: &Path, opts: &Options, libs: &[String]) -> Result<(), i32> {
    let cc = find_c_compiler(opts.release).ok_or_else(|| {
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
        eprintln!(
            "error[E0902]: cannot write temporary C file `{}`: {}",
            c_path.display(),
            e
        );
        return Err(1);
    }
    let rt_dir = runtime_dir();
    let mut cmd = Command::new(&cc);
    cmd.arg("-std=c11");
    cmd.args(["-Wall", "-Wextra", "-Werror"]);
    cmd.arg(format!("-O{}", opts.opt_level));
    if !opts.release {
        cmd.arg("-g");
    }
    cmd.arg("-I").arg(&rt_dir);
    cmd.arg(&c_path);
    if opts.library {
        cmd.args(["-c", "-DLEVY_NO_MAIN"]);
    } else {
        cmd.arg(rt_dir.join("levy_rt.c"));
        cmd.arg(rt_dir.join("levy_contract.c"));
        cmd.args(link_flags(libs));
    }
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

fn link_flags(libs: &[String]) -> Vec<String> {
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
    link_flags
}

#[allow(dead_code)]
fn _span_unused(_: Span) {}
