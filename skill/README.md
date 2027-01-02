# Levy agent skill

[levy/SKILL.md](levy/SKILL.md) teaches a coding agent how to write and check
Levy v1. It includes a quick start, focused references and a runnable library
with tests for valid, empty, malformed and overflowing input. The
[standard-library reference](levy/references/stdlib.md) documents all five
shipped projects (`std::arr`, `std::io`, `std::str`, `std::thread` and
`std::testy`), including every public Testy API for suites, assertions,
tables, matrices, traps, properties, snapshots, worker outcomes and reports.

## Install

Install `levyc` with its bundled standard library and runtime:

```sh
curl -fsSL https://raw.githubusercontent.com/Darknessking13/levy/HEAD/install.sh | sh
```

Install only this skill into the current project's `.agents/skills/levy`:

```sh
curl -fsSL https://raw.githubusercontent.com/Darknessking13/levy/HEAD/install.sh | sh -s -- --skill
```

The installer supports `--update`, `--reinstall`, `--uninstall`, `--skill` and
`--yes`. `LEVY_VERSION`, `LEVY_HOME`, `LEVY_BIN_DIR` and `LEVY_SKILL_DIR`
customize the tag, install root, launcher directory and skill destination.
`--skill` matches an installer-managed `levyc`, otherwise uses the latest
release, refuses symlink targets and prompts before replacing an existing
skill. On unsupported platforms, clone the repository and run
`cargo build --release -p levyc`. See [levy/SKILL.md](levy/SKILL.md) for the
complete installation and agent workflow.

In OpenCode in this checkout, mention `@levy` in a prompt. For example:

> @levy Write a library that reads a slice of integers and returns the first
> repeated value. Add tests for empty input, no repeats and a repeated zero.

The repository's `.agents/skills/levy` link points to `skill/levy`. To use
the skill elsewhere, run the `--skill` installer command in that project, or
copy the entire `levy/` directory into the destination project's
`.agents/skills/` or another skill directory supported by your agent.
Agents that read files directly can start at `skill/levy/SKILL.md`.

To try the bundled example from the repository root:

```sh
cargo build --locked --offline -p levyc
./target/debug/levyc check skill/levy/examples/scores
./target/debug/levyc run skill/levy/examples/scores/tests/count.levy --contracts=full
```

The test driver exits successfully without output when its assertions pass.
