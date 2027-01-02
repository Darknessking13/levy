# Projects and modules

With `levyc` on your `PATH`, create a program and a local library:

```sh
levyc init demo
levyc init math --lib
cd demo
levyc check
levyc run
levyc build --release
```

The generated program prints `Hello, Levy!`. `init` defaults to the current
directory. Pass `--name NAME` to override the directory name. It refuses to
overwrite the manifest or starter source.

Add this line under the existing `[dependencies]` in `demo/levy.toml`:

```toml
math = { path = "../math" }
```

Replace `demo/src/main.levy` with:

```levy
import std::io;
import math::{answer};

fn main() {
    io::println(str(answer()));
}
```

`levyc run` now prints `42`. For a complete example with a re-export, see
[greeting](../examples/project/levy.toml) and its
[messages library](../examples/project/messages/src/lib.levy).

## Selecting the input

| Command input | Entry and module root |
| --- | --- |
| No path | Search from the working directory upward for the nearest `levy.toml` and use its entry. |
| Directory or `levy.toml` | Use that project's manifest and entry. |
| `--root DIR` alone | Use `DIR/levy.toml` and its entry. |
| Explicit source file | Compile that file. Look for a manifest starting at its parent and walking upward. Fall back to the file's directory. |
| Source file with `--root DIR` | Compile that file with `DIR` as the module root. Read `DIR/levy.toml` if present. |

`--root` and a positional project directory or manifest both select a root;
use only one. An empty manifest is a valid root marker. An explicit source
file overrides the configured entry, including when that entry is missing.
The selected manifest and its dependency declarations are always validated.

## Manifest reference

```toml
[package]
name = "demo"
version = "0.1.0"
kind = "bin"
entry = "src/main.levy"

[build]
profile = "debug"

[profile.debug]
contracts = "full"
opt-level = 0

[profile.release]
contracts = "requires"
opt-level = 2
output = "dist/demo"

[dependencies]
math = { path = "../math" }

[workspace]
members = ["packages/*"]
```

All tables and keys are optional. The compiler reads a UTF-8 TOML subset:
one table header or assignment per line, bare keys, single-line basic
strings with TOML escapes, single-quoted literal strings, `#` comments,
integer optimization levels, inline path tables and single-line string
arrays for `[workspace].members`. A UTF-8 BOM and CRLF are accepted. Unknown
keys, repeated tables, duplicate keys and unsupported forms such as other
arrays or multiline strings produce diagnostics with the manifest path and
line. Use the exact table names shown above.

- `name` accepts ASCII letters, digits, `_` and `-`. The default artifact
  name is `app`. `version` is metadata with three decimal components and
  no leading zeros, except for zero itself.
- `kind` is `bin` (default) or `lib`. `entry` specifies a `.levy` file.
  It can also appear in `[build]` if absent from `[package]`. Relative
  paths start at the manifest directory. Without `entry`, try `src/main.levy`,
  `main.levy`, `src/lib.levy`, `lib.levy` in order. A `lib` package tries
  only the two library paths.
- `[build].profile` selects `debug` (default) or `release`. `--release`
  is shorthand for `--profile release`. `--profile=debug` also works.
- `[build]`, `[profile.debug]` and `[profile.release]` accept `output`,
  `contracts` and `opt-level`. Command-line flags take precedence, followed
  by the selected profile, shared build settings and compiler defaults.
  Only the primary project's build settings apply to the compilation.
- `contracts` accepts `off`, `requires` or `full`. `prove` reports E0809
  in v1. `opt-level` is an integer from 0 through 3 passed to the C compiler.
  Debug defaults to `full` and `-O0`; release defaults to `requires` and
  `-O2`. Changing optimization alone preserves the profile's arithmetic rules.
- `output` is a project-relative artifact filename. Absolute paths, `..`
  components and `.levy` or `.toml` extensions are rejected. Project builds
  default to `build/<profile>/<name>` for binaries and add `.o` for libraries.
  Explicit source builds keep `a.out` or `a.o` in the working directory.
  `-o PATH` overrides either location, relative to the working directory.
  The driver creates missing output directories. `check` performs compilation
  checks without invoking a C compiler. `run` builds a temporary executable,
  runs it in the caller's working directory and returns its exit status.

## Module lookup and visibility

`import lib::math;` loads `lib/math.levy` relative to the package root and
binds `math`. `import lib::math as m;` binds `m`. A selective import such as
`import lib::math::{answer};` binds just the requested names. `std::io`,
`std::str`, `std::arr`, `std::thread` and `std::testy` use the shipped
[standard library projects](../std/README.md). For example, `import std::io;`
selects `std/io/levy.toml`, whose entry is `std/io/src/lib.levy`.

Each `[dependencies]` key is a non-keyword ASCII Levy identifier other than
`std` or `_`. The value is a local directory or `.levy` file, written as a
quoted path or `{ path = "..." }`. A directory can have its own manifest and
dependencies. A file uses its parent as the package root. The alias takes
precedence over a local file with that name. `import math;` loads the
dependency's entry, and `import math::tools;` looks for `tools.levy` in its
root. Each package sees its own aliases. There is no registry, network fetch,
version solver or lockfile.

Inside a library entry, the following declarations expose both a module and
one of its items:

```levy
pub import src::english as en;
pub import src::english::{greet};
```

After `import messages;`, callers can use `messages::greet` or
`messages::en::greet`. `import messages::en::{greet};` works too. Import
paths prefer the longest existing file prefix, then follow public module
bindings. An ordinary import is private. Only public items can be re-exported.
The compiler checks duplicate bindings, field visibility and construction of
structs with private fields. Shared files are loaded once by canonical path.
Global initializers run in import order, dependencies first, and in source
order within each module. Cycles are errors. Nesting is limited to 64
packages and 128 modules along any one path.

`levyc check` and `levyc build` accept `kind = "lib"` without `main`.
`run` requires an executable. Levy dependencies compile from source in the
consumer's program. A standalone library build emits a C object; use
`export fn` and `--header out.h` for a C host, and link the runtime with
the object. `pub` and `pub import` only affect Levy visibility.

## Workspaces and `levyc test`

A monorepo root manifest can declare a workspace:

```toml
[workspace]
members = ["packages/*"]
```

Member paths are relative to the workspace root, must stay inside it, and
must contain their own `levy.toml`. Each segment may use `*` or `?`
wildcards; patterns that match no packages are errors. A member keeps its
own `[package]`, `[dependencies]` with local path dependencies and `tests/`
directory. Workspace membership does not add implicit imports; consumers keep
using `[dependencies]` with local `{ path = "../other-package" }` entries.
Nested workspaces and duplicate member package names are rejected. The root
manifest may also contain `[package]`: it then serves as
both the workspace root and a member. Without `[package]`, it is a virtual
workspace root; `check`, `build` and `run` require a package directory or an
explicit source file.

`levyc test` discovers and runs tests in the selected package or workspace:

```sh
levyc test                         # nearest package or workspace root
levyc test packages/app            # one package directory or levy.toml
levyc test packages/app/tests/add.levy
levyc test -p math                 # workspace member(s), repeatable
levyc test --release --contracts=off
```

Every `tests/**/*.levy` file under a selected package root is compiled as an
executable against that package's imports and dependencies and run with the
package directory as its working directory. Test files may use `std::testy`
or plain `assert`; only `.levy` files are collected. At a workspace root all
members run in deterministic order unless `-p NAME` / `--package NAME`
selects specific members. An explicit test file runs alone. `--release`,
`--profile` and `--contracts` are forwarded per package, using that package's
profile settings. `-o`, `--header` and `--emit-*` are rejected.

Results continue after compile or runtime failures. Each file prints
`test <package> <relative-path> ... ok` or `FAILED (exit N)` to stderr,
followed by a `test result: ...` summary. The exit status is `0` when every
test passes (including a package with no tests), `1` when any test fails and
`2` for usage or manifest errors. Child process output is not hidden or
reformatted.
