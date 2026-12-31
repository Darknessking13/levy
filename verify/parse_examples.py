#!/usr/bin/env python3
"""Parse every ```levy fenced code block in LEVY_SPEC.md and other spec files."""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(Path(__file__).resolve().parent))

from lark import Lark, UnexpectedInput

FILES = [ROOT / "LEVY_SPEC.md"]

def blocks(path):
    text = path.read_text()
    lines = text.splitlines()
    out = []
    i = 0
    while i < len(lines):
        m = re.match(r"^\s*```(\w*)\s*$", lines[i])
        if m and m.group(1) == "levy":
            start = i + 1
            i += 1
            buf = []
            while i < len(lines) and not re.match(r"^\s*```\s*$", lines[i]):
                buf.append(lines[i])
                i += 1
            out.append((start + 1, "\n".join(buf) + "\n"))
        i += 1
    return out

def main():
    p = Lark.open(str(ROOT / "verify" / "levy.lark"), parser="earley",
                  start="start", ambiguity="resolve", keep_all_tokens=False)
    total = fail = 0
    for path in FILES:
        for lineno, src in blocks(path):
            total += 1
            attempts = [("program", src)]
            if "let " in src and "{" not in src:
                attempts.append(("wrapped_stmt", "fn main() {\n" + src + "\n}\n"))
            ok = False
            best = None
            for mode, text in attempts:
                try:
                    p.parse(text)
                    ok = True
                    break
                except UnexpectedInput as e:
                    best = (mode, e)
            if not ok:
                fail += 1
                mode, e = best
                print(f"FAIL {path.name}:{lineno} (mode={mode}) line={getattr(e,'line', '?')} col={getattr(e,'column','?')} {type(e).__name__}")
    print(f"levy examples: {total}, failures: {fail}")
    return 1 if fail else 0

if __name__ == "__main__":
    sys.exit(main())
