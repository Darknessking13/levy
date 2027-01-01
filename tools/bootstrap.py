#!/usr/bin/env python3
"""Build the Levy scanner twice and compare it with the stage-0 Rust lexer."""

import argparse
import difflib
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]
SOURCE = "bootstrap/lexer.levy"
ENV = dict(os.environ, LC_ALL="C", TZ="UTC", SOURCE_DATE_EPOCH="0", LEVY_STD_DIR="std")


def run(*args, data=b"", statuses=(0,), timeout=60):
    p = subprocess.run(args, cwd=ROOT, env=ENV, input=data, capture_output=True, timeout=timeout)
    if p.returncode not in statuses:
        raise SystemExit(f"{args} exited {p.returncode}:\n{p.stderr.decode(errors='replace')}")
    return p


def same(label, left, right):
    if left != right:
        diff = difflib.unified_diff(left.decode().splitlines(), right.decode().splitlines(),
                                    fromfile="reference", tofile="candidate", lineterm="")
        raise SystemExit(f"{label} mismatch:\n" + "\n".join(diff)[:2000])


def build(levyc, tmp, sanitize):
    # Separate compiler processes exercise randomized Rust map iteration.
    def emit(stage):
        args = (levyc, "check", SOURCE, "--contracts=full", f"--emit-{stage}")
        first = run(*args).stdout
        second = run(*args).stdout
        if not first or os.fsencode(ROOT) in first:
            raise SystemExit(f"empty or checkout-dependent {stage}")
        same(stage, first, second)
        (tmp / f"lexer.{stage}").write_bytes(first)
        return first, second

    emit("ast")
    emit("ir")
    first, second = emit("c")

    flags = ["-std=c11", "-Wall", "-Wextra", "-Werror", "-Iruntime"]
    if sanitize:
        flags += ["-fsanitize=address,undefined", "-fno-sanitize-recover=all"]
    for cc in ("gcc", "clang"):
        # Use stdin so the C compiler never embeds the temporary path.
        exe = tmp / f"lexer-{cc}"
        command = (cc, *flags, "-x", "c", "-", "runtime/levy_rt.c", "runtime/levy_contract.c",
                   "-pthread", "-lm", "-o", exe)
        run(*command, data=first)
        previous = exe.read_bytes()
        run(*command, data=second)
        if previous != exe.read_bytes():
            raise SystemExit(f"{cc}: consecutive binaries differ")
    print("lexer.c sha256", hashlib.sha256(first).hexdigest())


def check(levyc, tmp):
    vectors = json.loads((ROOT / "bootstrap/vectors.json").read_text(encoding="utf-8"))
    inputs = []
    for name, text in vectors.items():
        path = tmp / f"{name}.levy"
        path.write_bytes(text.encode())
        inputs.append((path, int(name.startswith("bad_"))))
    for folder in ("bootstrap", "std", "examples", "tests"):
        for path in sorted((ROOT / folder).rglob("*.levy")):
            inputs.append((path.relative_to(ROOT), None if folder == "tests" else 0))

    kinds, codes = set(), set()
    count = 0
    for path, expected in inputs:
        ref = run(levyc, "check", path, "--emit-token-spans", statuses=(0, 1))
        if expected is not None and ref.returncode != expected:
            raise SystemExit(f"{path}: unexpected reference status {ref.returncode}")
        if not ref.stdout.splitlines() or not ref.stdout.splitlines()[-1].startswith(b"eof\t"):
            raise SystemExit(f"{path}: missing end token")
        for cc in ("gcc", "clang"):
            label = f"{cc}: {path.name}"
            got = run(tmp / f"lexer-{cc}", data=os.fsencode(path) + b"\n", statuses=(0, 1))
            same(label + " diagnostics", ref.stderr, got.stderr)
            same(label + " tokens", ref.stdout, got.stdout)
            if ref.returncode != got.returncode:
                raise SystemExit(f"{label}: exit status mismatch")
        count += len(ref.stdout.splitlines())
        kinds.update(row.split(b"\t")[0] for row in ref.stdout.splitlines())
        codes.update(row.split(b"\t")[0] for row in ref.stderr.splitlines())
    if len(kinds) != 126:
        raise SystemExit(f"expected all 126 v1 token kinds, found {len(kinds)}")
    if codes != {f"L{i:04d}".encode() for i in range(1, 18)}:
        raise SystemExit(f"incomplete diagnostic coverage: {sorted(codes)}")
    print(f"GCC and Clang matched Rust: {len(inputs)} inputs, {count} tokens, "
          f"{len(kinds)} kinds, {len(codes)} diagnostic codes")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--levyc", type=Path, help="use an existing stage-0 executable")
    parser.add_argument("--out", type=Path, default=ROOT / "target/bootstrap")
    parser.add_argument("--sanitize", action="store_true", help="enable ASan and UBSan")
    args = parser.parse_args()
    if args.levyc:
        levyc = args.levyc.resolve()
    else:
        result = run("cargo", "build", "--locked", "--offline", "--message-format=json",
                     "-p", "levyc", timeout=300)
        levyc = next(Path(item["executable"]) for item in map(json.loads, result.stdout.splitlines())
                     if item.get("executable") and item["target"]["name"] == "levyc")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as directory:
        tmp = Path(directory)
        build(levyc, tmp, args.sanitize)
        check(levyc, tmp)
        for name in ("lexer.ast", "lexer.ir", "lexer.c", "lexer-gcc", "lexer-clang"):
            (tmp / name).replace(out / name)


if __name__ == "__main__":
    main()
