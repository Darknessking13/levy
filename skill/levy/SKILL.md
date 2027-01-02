---
name: levy
description: Write, review, debug, and test Levy v1 programs and libraries. Use for .levy files, levy.toml projects, levyc diagnostics, std:: imports, slices and ownership, error unions, contracts, pools, threads, or Levy C interop.
---

# Write Levy v1

Produce code that works with the project's `levyc`. Follow the surrounding
module layout, naming, error policy and tests. Keep changes in Levy unless
the task calls for compiler, runtime or C work.

## Start with the task

1. Find the nearest `levy.toml`, its entry, and a caller or test. For a single
   file without a manifest, use its directory as the module root. For a new
   project use `levyc init demo` or `levyc init demo --lib`.
2. Decide who owns each buffer, whether the caller needs mutation, and how
   absence or invalid input reaches the caller. Write the signature first.
3. Open the relevant guides below with the file reader. Resolve links from
   the directory containing `SKILL.md`, even if the agent lists no attachments.
4. Implement a small working path, check it, then add the failure cases.
   When fixing a bug, reproduce it before editing and keep a regression test.

| Task | Read |
| --- | --- |
| Projects, imports, profiles, CLI and compiler errors | [Build and diagnose](references/projects.md) |
| Types, control flow, slices, copying, generics, error handling | [Language patterns](references/language.md) |
| All five `std::` projects, full APIs, Testy suites/traps/properties/snapshots | [Standard library](references/stdlib.md) |
| Contracts, refinements, pools, recursion, workers, C calls | [Advanced features](references/advanced.md) |
| Build a library and exercise its public API | [Example manifest](examples/scores/levy.toml), [source](examples/scores/src/lib.levy), [test](examples/scores/tests/count.levy) |

## A complete program

```levy
import std::io;

fn first_positive(xs: [:]const i32) -> i32? {
    for x in xs {
        if x > 0 { return Some(x); }
    }
    return null;
}

fn main() {
    let values: [i32; 4] = [-3, 0, 7, 9];
    match first_positive(values[..]) {
        Some(n) => io::println(str("first: ", n)),
        null => io::println("none"),
    }
}
```

This prints `first: 7`. The function borrows the input and returns a value.
An empty slice takes the same `null` path as a slice with no positive values.

## Decisions that prevent common mistakes

- Prefer `let`. Use `var` for reassignment or mutable storage. Write `const`
  for compile-time constants. End statements with `;`. Omit it on a block's
  final expression when the block should yield that value.
- Use `::` for module items, `.` for fields and enum variants, and `.[T]`
  for explicit generic calls. Write free functions; `impl` reports E1009.
- Choose `[:]const T` to read, `[:]T` to change elements, `&[+]T` to resize a
  caller's buffer, and `[+]T` for an owned growable result. Keep the owner
  alive through the last use of every slice. Return owned data for new text.
- Strings are bytes. Use `[:]const u8` for input, `[+]u8` for building text,
  and `io::println(str("count=", n))` for output. `.len` is an `i64` field.
  Small untyped integers default to `i32`; type indices and totals explicitly.
- Use `T?` with `Some`/`null` for absence and `T ! E` with `Ok`/`Err` for
  failure. `?` propagates compatible failures; `??` deliberately supplies a
  default. Match errors that need reporting. Postfix `!` aborts on failure.
- Use the shipped modules `std::io`, `std::str`, `std::arr`, `std::thread`
  and `std::testy`. Check the public functions before proposing a new API.
  [Standard library](references/stdlib.md) documents every project's
  signatures, error behavior, and the full Testy configuration, assertions,
  tables, traps, properties, snapshots, workers and reports. In a compiler
  checkout, consult `std/<name>/src/lib.levy`, `std/<name>/tests/`,
  `docs/PROJECTS.md` and `spec/LEVY_SPEC.md`. Verify unfamiliar syntax with
  the compiler; the spec includes illustrative and future features.

## Standard library at a glance

| Import | Core APIs |
| --- | --- |
| `std::arr` | `swap`, `find`, `filter`, `map`, `fold`, `sort` over slices and callbacks |
| `std::io` | `print`, `println`, `eprintln`, `read_file`, `write_file`, `append_file`, `read_line`, `IoErr` |
| `std::str` | `len`, `eq`, `trim`, `starts_with`, `ends_with`, `find`, `contains`, `split`, `words`, `is_valid_utf8`, `parse_i64`, `parse_f64`, `ParseErr` |
| `std::thread` | `hardware_threads`, `sleep_ms` |
| `std::testy` | `run`/`run_and_exit`, `suite`, `test`/`test_try`, assertions (`expect_*`/`require_*`), `table`, `matrix`, `with_fixture`, `repeat`, trap blame checks, RNG properties and shrinking, snapshots, worker outcomes, Tree/Compact/Verbose/Quiet/TAP/NDJSON/JUnit reports |

Read [references/stdlib.md](references/stdlib.md) for exact signatures,
behavior, examples and the complete `std::testy` API surface.

## Verify before handing back code

Use `levyc` on PATH, or build it in the compiler checkout with
`cargo build --locked --offline -p levyc` and use `target/debug/levyc` there.
Run commands from the user's project, using the compiler's full path as needed.

1. Run `levyc check` on the project or `levyc check main.levy` for a file.
   Fix the first diagnostic and repeat. Preserve existing checks and contracts.
2. Run `levyc run --contracts=full` for a safe executable. For a library,
   use `levyc build` and run an executable test driver that imports the public
   API. Exercise a normal case and relevant empty, invalid or boundary inputs.
   Check output and exit status.
3. Check release behavior when arithmetic, profiles or contracts matter.
   Report what changed and what ran. If a prerequisite is missing, state which
   checks remain unverified. `check` alone does not compile or run the C output.
