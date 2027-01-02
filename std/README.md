# Levy standard library

Each `std::<name>` import selects a library project in this directory. Each
project has its own `levy.toml`, `src/lib.levy` and `tests/` directory.

| Import | Source | Local test |
| --- | --- | --- |
| `std::arr` | [Generic array and slice helpers](arr/src/lib.levy) | [Sorting and search](arr/tests/sort.levy) |
| `std::io` | [Console and file I/O](io/src/lib.levy) | [Output streams](io/tests/console.levy) |
| `std::str` | [Byte strings, UTF-8 and number parsing](str/src/lib.levy) | [Trimming and splitting](str/tests/text.levy) |
| `std::thread` | [Processor count and sleep](thread/src/lib.levy) | [Hardware and sleep](thread/tests/hardware.levy) |
| `std::testy` | [Testing framework](testy/src/lib.levy) | [Runner](testy/tests/core.levy), [assertions](testy/tests/assertions.levy), [properties](testy/tests/properties.levy), [traps](testy/tests/traps.levy), [formatting](testy/tests/formatting.levy) |

## Build and test

From the repository root:

```sh
cargo build -p levyc
./target/debug/levyc check std/arr
./target/debug/levyc build std/arr --release
./target/debug/levyc run std/arr/tests/sort.levy --contracts=full
./target/debug/levyc test std/arr --contracts=full
```

With `levyc` on `PATH`, you can also run `levyc check` and `levyc build`
inside any project. To build them all from the repository root:

```sh
for manifest in std/*/levy.toml; do
    ./target/debug/levyc build "$manifest" --release || exit 1
done
```

The object for `arr` lands at `std/arr/build/release/arr.o`. Levy programs
import the library sources directly. Generic helpers such as `arr::sort`
are specialized in the consuming program. Standalone objects do not provide
a separately linkable Levy ABI.

`cargo test -p levyc --test m20` builds every project in both profiles, runs
the local tests and checks override handling. The original smoke tests use
`src::lib` directly. Each project also exercises the `std::testy` facade.

## Writing tests

Save a test as an executable file under `tests/` and run `levyc test` (or
`levyc run` for one file):

```levy
import std::testy;
import std::str;

fn main() {
    testy::run_and_exit(testy::plain_config(), |r| {
        testy::test_try(r, "parse a number", |t| {
            let n = testy::require_ok(t, str::parse_i64("42"))?;
            testy::expect_eq(t, n, 42);
            return Ok(());
        });
    });
}
```

`expect_*` records a failure and continues. `require_*?` stops a fallible
case and runs deferred cleanup. `run_and_exit` exits with code 1 for a failed
case or unexpected pass. Use `run` to inspect a `Summary` yourself.

`default_config()` uses ANSI, `plain_config()` produces ASCII, and
`ci_config(title)` selects TAP v13. Set `Config.format` to `OutputFormat.Jsonl`
for NDJSON on stdout. Set `jsonl_path` or `junit_path` to write a report
alongside any stdout format. `levyc test` runs each file with the package root as its working directory;
snapshot and report paths are relative to that directory. Only enable `update_snapshots` to create or replace
goldens intentionally. Property bodies can run repeatedly during shrinking;
keep them deterministic. See the [API and examples](testy/DESIGN.md).

## Using a different standard library

Set `LEVY_STD_DIR` to the directory containing the projects. For
example, `LEVY_STD_DIR=std ./target/debug/levyc run examples/01_hello.levy`
uses this checkout. Resolution is per module. Within each search directory,
`<name>/levy.toml` takes precedence over the legacy `<name>.levy` file.
The selected manifest must describe a `lib` package with an existing entry.
Its imports and path dependencies resolve from that package's root. An
invalid manifest reports an error at the import site.

See [Projects and modules](../docs/PROJECTS.md) for the manifest format.
