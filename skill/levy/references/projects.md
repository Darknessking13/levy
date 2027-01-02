# Build and diagnose a Levy project

## Select the target

| Input | Check | Exercise |
| --- | --- | --- |
| Standalone file | `levyc check hello.levy` | `levyc run hello.levy` |
| Application | `levyc check demo` | `levyc run demo --contracts=full` and `levyc test demo` |
| Library | `levyc check scores` | `levyc test scores` or `levyc run scores/tests/count.levy` |

With no path, `check`, `build` and `run` use the nearest ancestor `levy.toml`.
An explicit `.levy` file replaces the entry and retains the enclosing project's
imports and profiles. `levyc check path/to/file.levy --root DIR` overrides
module lookup. A directory or manifest argument already selects the root.
Relative paths in a running program start in the caller's working directory.

`check` works without a C toolchain. `run` and `build` need a C11 compiler and
the Levy runtime. For a relocated compiler, `LEVY_RUNTIME_DIR` points to the
directory with `levy_rt.h` and the runtime sources. `LEVY_STD_DIR` points to
the parent of `io/`, `str/`, `arr/`, `thread/` and `testy/`.

## Create or extend a package

Use `levyc init demo` for a binary (`src/main.levy`) or `levyc init scores --lib`
for a library (`src/lib.levy`). For an existing project edit the manifest in
place. Here is a complete consumer manifest for a sibling `scores` directory:

```toml
[package]
name = "demo"
version = "0.1.0"
kind = "bin"
entry = "src/main.levy"

[dependencies]
scores = { path = "../scores" }
```

Use this `src/main.levy` with the [example library](../examples/scores/src/lib.levy):

```levy
import std::io;
import scores::{count_passing};

fn main() {
    match count_passing("46 50 72", 50) {
        Ok(n) => io::println(str("passed: ", n)),
        Err(_) => io::eprintln("invalid score"),
    }
}
```

This prints `passed: 2`. `levyc build demo --release` produces
`demo/build/release/demo` by default. `levyc build scores` emits
`scores/build/debug/scores.o` for C interop. Levy dependencies compile from
source. A library test is an ordinary executable with its own `fn main()`;
see [count.levy](../examples/scores/tests/count.levy). `levyc test` runs all
such files under `tests/`, recursively.

### Test and monorepo workspaces

Put executable test drivers under `tests/` in each package. `levyc test` finds
`tests/**/*.levy` recursively, compiles each file against the package root and
dependencies, and runs it with the package directory as its working directory.
It continues after failures, prints one line per file plus a summary, and exits
1 on any failure. Pass a `.levy` file to run just that test, or `-p NAME` at a
workspace root to select members; `--release`, `--profile` and `--contracts`
work as for `run`.

A monorepo root manifest declares member packages while each member keeps its
own manifest and local path dependencies:

```toml
[workspace]
members = ["packages/*"]
```

`members` accepts relative paths with `*`/`?` wildcard segments; every member
needs a `levy.toml`, names must be unique, and nested workspaces are rejected.
Workspace membership does not add implicit imports: each consumer declares
local `[dependencies]` with `{ path = "../other-package" }`.
If the root also has `[package]`, it is a member too; otherwise it is a virtual
workspace and `check`/`build`/`run` must target a package or source file.

### Resolve an import

1. Standard modules use `import std::io;`. A local dependency alias such as
   `scores` selects that dependency's entry, ahead of a same-named local file.
   Dependency paths are relative to the declaring manifest. Use local paths;
   v1 has no registry or version resolver.
2. Other paths start at the **package root**. From `src/main.levy`, use
   `import src::math as m;` for `src/math.levy`, then call `m::add(a, b)`.
   `import src::math::{add};` binds just `add`. Avoid import cycles.
3. Use `pub fn` and `pub import src::math::{add};` to expose an API. `pub`
   on a struct leaves fields private unless marked `pub` individually. Supply
   a public constructor function for a struct with private fields.

### Select checks deliberately

Debug defaults to `--contracts=full` and `-O0`; release defaults to
`--contracts=requires` and `-O2`. Settings resolve from CLI flags, then the
selected `[profile.debug]` or `[profile.release]`, then `[build]`, then
defaults. Only the primary package controls the build. `-o PATH` overrides
the artifact path relative to the working directory.

## Diagnose the first failure

Read the source span and the compiler's notes. Try `levyc --explain E0302`
for a §11 code. Inspect the parse with `levyc check file.levy --emit-ast`.
`--emit-tokens` and `--emit-ast` stop early; rerun a plain
`check` after the fix. For a C compiler error inspect `--emit-c` and its
`#line` location, then reduce the Levy source that triggers it.

| Code | Repair |
| --- | --- |
| E0101 / E0104 / E0107 | Move the owner outward, end a view before shrinking, or store an owned value instead of a view into `[+-]T`. |
| E0201 / E0205 | Borrow a non-fixed argument or explicitly `copy` the owner. Use `&const` for reads and `var` storage for writes. |
| E0302 | Match operand widths and signs. Use `i64` for `.len` arithmetic and cast typed inputs before combining. |
| E0401 | Cover missing variants, including `null` or `Err` when applicable. |
| E0503 / E0601 | Move recursive scratch space into the caller. Pass a closure directly to a generic callable parameter. |
| E0702 | Ensure the `bail` target is active on every path, or return an error union and propagate it. |
| E0801 / E0803 / E0807 | Check purity, add a decreasing loop measure, or specify the error postcondition. See [contracts](advanced.md#contracts-and-refinements). |
| E0905 / E0906 | Check manifest spelling, entry, workspace root and package kind. Run a binary or a test driver for a library. |
| E1009 | Read the unsupported construct in the diagnostic. For `impl`, move behavior to a free function taking the receiver explicitly. |
