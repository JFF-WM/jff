#!/usr/bin/env python3
"""Writes src/primitives/emoji_data.rs: the emoji the picker offers.

The table that ships is a starter set of about 170. This builds the whole of Unicode's emoji from
the two files Unicode publishes, no other tool needed:

  emoji-test.txt    the emoji, their names and the order a picker lists them in
  CLDR annotations  the search keywords ("lol" finds the face with tears of joy)

Both can be a path or a URL, the defaults download them. The keywords already in the file being
replaced are kept, so the ones written by hand ("rofl", "lol") are not lost.

  tools/gen-emoji-table.py                       # download, rewrite emoji_data.rs
  tools/gen-emoji-table.py --skin-tones          # also every skin tone variant (about 3x as many)
  tools/gen-emoji-table.py --max-version 15.1    # leave out emoji newer than your emoji font

Then set `max-results 5000` in the `emoji-picker` block of the config, or only the first 48 show,
and rebuild.
"""

import argparse
import re
import sys
import urllib.request
import xml.etree.ElementTree as ET
from pathlib import Path

EMOJI_TEST = "https://unicode.org/Public/emoji/latest/emoji-test.txt"
ANNOTATIONS = [
    "https://raw.githubusercontent.com/unicode-org/cldr/main/common/annotations/en.xml",
    "https://raw.githubusercontent.com/unicode-org/cldr/main/common/annotationsDerived/en.xml",
]
DEFAULT_OUT = Path(__file__).resolve().parent.parent / "src/primitives/emoji_data.rs"

VS16 = "\ufe0f"
SKIN_TONES = range(0x1F3FB, 0x1F400)

LINE = re.compile(
    r"^(?P<cps>[0-9A-Fa-f ]+?)\s*;\s*(?P<status>[a-z-]+)\s*#\s*\S+\s+E(?P<ver>\d+\.\d+)\s+(?P<name>.+?)\s*$"
)
HAND_WRITTEN = re.compile(
    r'\("((?:[^"\\]|\\.)*)"\s*,\s*"(?:[^"\\]|\\.)*"\s*,\s*"((?:[^"\\]|\\.)*)"\)'
)


def read(source):
    if re.match(r"https?://", source):
        print(f"downloading {source}", file=sys.stderr)
        with urllib.request.urlopen(source, timeout=60) as response:
            return response.read().decode("utf-8")
    return Path(source).read_text(encoding="utf-8")


def version(text):
    return tuple(int(part) for part in text.split("."))


def parse_emoji_test(text, skin_tones, max_version):
    """(glyph, name) of every fully-qualified emoji, in the file's order."""
    seen, out = set(), []
    for line in text.splitlines():
        match = LINE.match(line)
        if not match or match["status"] != "fully-qualified":
            continue
        if max_version and version(match["ver"]) > max_version:
            continue
        codes = [int(cp, 16) for cp in match["cps"].split()]
        if not skin_tones and any(cp in SKIN_TONES for cp in codes):
            continue
        glyph = "".join(map(chr, codes))
        if glyph not in seen:
            seen.add(glyph)
            out.append((glyph, match["name"].lower()))
    return out


def parse_annotations(texts):
    """{glyph: [keyword, ...]} from CLDR annotation files."""
    keywords = {}
    for text in texts:
        root = ET.fromstring(text)
        for node in root.iter("annotation"):
            if node.get("type") == "tts" or not node.text:
                continue
            words = [w.strip().lower() for w in node.text.split("|") if w.strip()]
            keywords.setdefault(node.get("cp"), []).extend(words)
    return keywords


def parse_hand_written(path):
    """{glyph: keywords} from an emoji_data.rs written by this script or by hand."""
    if not path or not Path(path).is_file():
        return {}
    found = {}
    for match in HAND_WRITTEN.finditer(Path(path).read_text(encoding="utf-8")):
        found[match[1]] = match[2]
    return found


def lookup(table, glyph):
    for key in (glyph, glyph.replace(VS16, ""), glyph + VS16):
        if key in table:
            return table[key]
    return None


def rust_string(text):
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def keywords_for(glyph, name, cldr, hand):
    """Hand-written words first, then CLDR's, each word once, none that the name already has."""
    in_name = set(name.replace(":", " ").replace(",", " ").split())
    words = []
    for source in (lookup(hand, glyph) or "", " ".join(lookup(cldr, glyph) or [])):
        for word in source.lower().replace(":", " ").replace(",", " ").split():
            if word not in words and word not in in_name:
                words.append(word)
    return " ".join(words)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--emoji-test", default=EMOJI_TEST, help="emoji-test.txt, a path or a URL"
    )
    parser.add_argument(
        "--annotations", action="append", help="a CLDR annotations file (repeatable)"
    )
    parser.add_argument(
        "--keep-keywords",
        default=str(DEFAULT_OUT),
        help="emoji_data.rs whose keywords to keep",
    )
    parser.add_argument(
        "--skin-tones", action="store_true", help="include the skin tone variants"
    )
    parser.add_argument(
        "--max-version", help="leave out emoji newer than this Emoji version, e.g. 15.1"
    )
    parser.add_argument("-o", "--out", default=str(DEFAULT_OUT))
    args = parser.parse_args()

    emoji = parse_emoji_test(
        read(args.emoji_test),
        args.skin_tones,
        version(args.max_version) if args.max_version else None,
    )
    if not emoji:
        sys.exit("no emoji found: is that emoji-test.txt?")
    cldr = parse_annotations(
        [read(source) for source in (args.annotations or ANNOTATIONS)]
    )
    hand = parse_hand_written(args.keep_keywords)

    lines = [
        "//! The emoji the picker offers: glyph, name, search keywords (all lowercase). Written by",
        "//! `tools/gen-emoji-table.py` from Unicode's emoji-test.txt and the CLDR annotations, in the",
        "//! order a picker lists them, run it again rather than editing this by hand.",
        "//! `emoji_picker::EmojiPicker::with_table` takes another table.",
        "",
        "pub type Emoji = (&'static str, &'static str, &'static str);",
        "",
        "pub const TABLE: &[Emoji] = &[",
    ]
    for glyph, name in emoji:
        lines.append(
            f"    ({rust_string(glyph)}, {rust_string(name)}, "
            f"{rust_string(keywords_for(glyph, name, cldr, hand))}),"
        )
    lines.append("];")
    Path(args.out).write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{len(emoji)} emoji written to {args.out}", file=sys.stderr)


if __name__ == "__main__":
    main()
