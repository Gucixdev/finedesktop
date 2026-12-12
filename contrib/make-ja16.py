#!/usr/bin/env python3
"""Cut the 16x16 glyphs finedesktop needs for Japanese out of GNU Unifont (JP build, .hex).

usage: contrib/make-ja16.py unifont_jp-X.hex > src/.finedesktop/fonts/ja16.hex

Kept: every kana, the CJK punctuation and fullwidth forms, and each character that src/i18n/ja.tsv uses.
Unifont is GPL-2.0-or-later with the font embedding exception and also under the SIL OFL 1.1; the subset
is a font file, not code, and is credited in README.md.
"""
import sys

root = __file__.rsplit("/contrib/", 1)[0] if "/contrib/" in __file__ else "."
need = set()
for line in open(f"{root}/src/i18n/ja.tsv", encoding="utf-8"):
    if line.startswith("#") or "\t" not in line:
        continue
    need.update(ord(c) for c in line.split("\t", 1)[1])
keep = set(range(0x3000, 0x3100)) | set(range(0xFF01, 0xFF5F))
want = {c for c in need if c > 0x7F} | keep
out, got = [], set()
for line in open(sys.argv[1], encoding="ascii"):
    cp, bits = line.strip().split(":")
    c = int(cp, 16)
    if c in want and len(bits) == 64:
        out.append(f"{cp}:{bits}")
        got.add(c)
missing = sorted(c for c in need if c > 0x7F and c not in got)
print("\n".join(out))
if missing:
    print("no 16x16 glyph for:", " ".join(f"U+{c:04X} {chr(c)}" for c in missing), file=sys.stderr)
