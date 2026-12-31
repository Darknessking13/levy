#!/usr/bin/env python3
"""Convert grammar.ebnf (ISO-ish EBNF) to a Lark grammar and validate it.

Usage: python3 verify/grammar_to_lark.py
Writes verify/levy.lark and reports LALR conflicts / left recursion.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "grammar.ebnf"
OUT = ROOT / "verify" / "levy.lark"

TERMINALS = r"""
IDENT: /[A-Za-z_][A-Za-z0-9_]*/
INT_LIT: /0[xX][0-9a-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|[0-9][0-9_]*/
FLOAT_LIT.2: /[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?[0-9_]+)?|[0-9][0-9_]*[eE][+-]?[0-9_]+/
FLOAT_LIT_TUPLE_PAIR.1: /[0-9]+\.[0-9]+/
CHAR_LIT: /'(\\.[^']*|[^'\\\n])'/
STRING_LIT: /"(\\.[^"]*|[^"\\\n])*"/
RAW_STRING_LIT: /r#*"[^"]*"#*/
MULTILINE_STRING_LIT: /\x22\x22\x22[\s\S]*?\x22\x22\x22/
%ignore /[ \t\r\n]+/
%ignore /\/\/[^\n]*/
%ignore /\/\*(.|\n)*?\*\//
"""


def strip_comments(text: str) -> str:
    out = []
    i = 0
    n = len(text)
    depth = 0
    while i < n:
        if text.startswith("(*", i):
            depth += 1
            i += 2
            continue
        if depth and text.startswith("*)", i):
            depth -= 1
            i += 2
            continue
        if depth:
            i += 1
            continue
        out.append(text[i])
        i += 1
    if depth:
        raise ValueError("unterminated comment")
    return "".join(out)


def split_rules(text: str):
    rules = []
    cur = []
    in_str = False
    for ch in text:
        if ch == '"':
            in_str = not in_str
            cur.append(ch)
        elif ch == ";" and not in_str:
            rules.append("".join(cur).strip())
            cur = []
        else:
            cur.append(ch)
    tail = "".join(cur).strip()
    if tail:
        raise ValueError("trailing text after final ;: " + tail[:80])
    return [r for r in rules if r]


def snake(name: str) -> str:
    if name.isupper():
        return name
    s = re.sub(r"(?<!^)(?<![A-Z_])([A-Z])", r"_\1", name)
    s = re.sub(r"(?<=[A-Z])([A-Z][a-z])", r"_\1", s)
    return s.lower()


def tokenize(s):
    out = []
    i = 0
    while i < len(s):
        c = s[i]
        if c == '"':
            j = i + 1
            while j < len(s) and s[j] != '"':
                j += 1
            out.append(s[i:j + 1])
            i = j + 1
        elif c.isalnum() or c == '_':
            j = i
            while j < len(s) and (s[j].isalnum() or s[j] == '_'):
                j += 1
            out.append(s[i:j])
            i = j
        elif c in '()[]{}|,':
            out.append(c)
            i += 1
        else:
            i += 1
    return out


def to_lark_rhs(rhs: str) -> str:
    toks = tokenize(rhs)
    pos = 0

    def parse_seq(stop):
        nonlocal pos
        items = []
        while pos < len(toks):
            t = toks[pos]
            if t in stop:
                break
            pos += 1
            if t == ",":
                continue
            if t in ("(", "[", "{"):
                inner = parse_seq({")" if t == "(" else "]" if t == "[" else "}"})
                if pos >= len(toks):
                    raise ValueError("unbalanced group")
                pos += 1  # closing
                if t == "[":
                    items.append(f"({inner})?")
                elif t == "{":
                    items.append(f"({inner})*")
                else:
                    items.append(f"({inner})")
            elif t == "|":
                items.append("|")
            elif t.startswith('"'):
                items.append(t)
            elif t.isupper():
                items.append(t)
            else:
                items.append(snake(t))
        # merge items around | into an alternation string
        return " ".join(items).strip()

    return parse_seq(set())


def main():
    raw = SRC.read_text()
    body = strip_comments(raw)
    rules = split_rules(body)
    lines = [TERMINALS.strip(), "", "start: program", ""]
    rule_names = []
    for r in rules:
        if "=" not in r:
            raise ValueError("bad rule: " + r[:120])
        name, rhs = r.split("=", 1)
        name = name.strip()
        lname = snake(name)
        rule_names.append(name)
        rhs = " ".join(rhs.split())
        lines.append(f"{lname}: {to_lark_rhs(rhs)}")
    OUT.write_text("\n".join(lines) + "\n")
    print(f"wrote {OUT} with {len(rule_names)} rules")
    print("rules:", ", ".join(rule_names[:8]), "...")

    from lark import Lark
    try:
        p = Lark.open(str(OUT), parser="lalr", start="start", maybe_placeholders=False)
        print("LALR: OK, no conflicts reported by Lark")
    except Exception as e:
        print("LALR ERROR/CONFLICTS:")
        print(str(e)[:4000])
    try:
        p2 = Lark.open(str(OUT), parser="earley", start="start", ambiguity="explicit")
        print("Earley: grammar loaded OK")
    except Exception as e:
        print("EARLEY ERROR:")
        print(str(e)[:4000])
    return 0


if __name__ == "__main__":
    sys.exit(main())
