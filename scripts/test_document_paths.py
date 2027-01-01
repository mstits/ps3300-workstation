"""Keep the pages pointing at things that exist.

Evidence references must outlive the Mac clearing its temporary files. A local
link in a Markdown page must name a file that exists, spelled with the same
case, and a link to a heading must name a heading of that page. Web addresses
are not opened. Code and HTML comments hold no links.
"""

import html
import os
import re
import unicodedata
import unittest
from functools import lru_cache
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
TEMP = re.compile(r"(?<![\w./-])/(?:private/)?tmp(?:/|$)")
FOLDERS = ("docs", "reference", "corpus", ".github", "presets", "crates", "scripts")

FENCE = re.compile(r"^[ \t>]*(`{3,}|~{3,})(.*)$")
COMMENT = re.compile(r"<!--.*?-->", re.S)
CODE = re.compile(r"(?<!`)(`+)(?!`)((?:(?!\n[ \t]*\n).)+?)(?<!`)\1(?!`)", re.S)

# [text](target "title"): the target is in <> or has balanced parentheses.
INLINE = re.compile(r"\]\(\s*(<[^<>\n]*>|(?:[^\s()]|\((?:[^\s()]|\([^\s()]*\))*\))+)")
REFERENCE = re.compile(
    r"^[ \t>]*\[(?!\^)[^\]\n]+\]:[ \t]*(<[^<>\n]*>|\S+)"
    r"""(?:[ \t]+(?:"[^"\n]*"|'[^'\n]*'|\([^)\n]*\)))?[ \t]*$""",
    re.M,
)
ATTRIBUTE = r"""\s+([^\s"'=<>`/]+)(?:\s*=\s*("[^"]*"|'[^']*'|[^\s"'=<>`]+))?"""
TAG = re.compile(r"<[A-Za-z][\w-]*(?:%s)*\s*/?>" % ATTRIBUTE)
ATTRIBUTE = re.compile(ATTRIBUTE)

# The three ways a page writes a heading.
HEADING = re.compile(
    r"^[ \t>]*#{1,6}[ \t]+(?P<atx>.*?)(?:[ \t]+#+)?[ \t]*$"
    r"|^(?P<setext>(?![ \t]*(?:[-*+>|#<]|\d+\.)[ \t])[ \t]{0,3}[^\s|].*)\n[ \t]{0,3}(?:=+|-+)[ \t]*$"
    r"|<h[1-6][^>]*>(?P<html>(?s:.*?))</h[1-6]>",
    re.M,
)


def pages(root):
    found = list(root.glob("*.md"))
    for folder in FOLDERS:
        found.extend((root / folder).rglob("*.md"))
    return sorted(found)


def without_fences(text):
    """Blank fenced code, keeping the line numbers."""
    lines, fence = [], ""
    for line in text.split("\n"):
        mark = FENCE.match(line)
        if fence:
            if mark and mark[1].startswith(fence) and not mark[2].strip():
                fence = ""
            line = ""
        elif mark and not (mark[1][0] == "`" and "`" in mark[2]):
            fence, line = mark[1], ""
        lines.append(line)
    return "\n".join(lines)


def blank(match):
    return "\n" * match[0].count("\n") or " "


def links(text):
    """Yield (line number, target) for each link and image in a page."""
    text = COMMENT.sub(blank, without_fences(text))
    text = CODE.sub(lambda m: "x" + "\n" * m[0].count("\n"), text)
    found = [(m.start(1), m[1].strip("<>")) for p in (INLINE, REFERENCE) for m in p.finditer(text)]
    for tag in TAG.finditer(text):
        for attribute in ATTRIBUTE.finditer(tag[0]):
            name, value = attribute[1].lower(), (attribute[2] or "").strip("\"'")
            if name in ("href", "src"):
                targets = [value]
            elif name == "srcset":
                targets = [part.split()[0] for part in value.split(",") if part.split()]
            else:
                continue
            found.extend((tag.start() + attribute.start(1), t) for t in targets)
    for at, target in sorted(found):
        yield text.count("\n", 0, at) + 1, html.unescape(target)


def slug(heading):
    """GitHub's anchor for a heading, before any -1 for a repeat."""
    parts = CODE.split(heading)  # plain, ticks, code, plain, ...
    for i in range(0, len(parts), 3):
        plain = re.sub(r"!\[[^\]]*\]\([^)]*\)", "", parts[i])
        plain = re.sub(r"\[([^\]]*)\](?:\([^)]*\)|\[[^\]]*\])", r"\1", plain)
        plain = html.unescape(TAG.sub("", re.sub(r"</[\w-]+>", "", plain)))
        parts[i] = re.sub(r"(?<!\w)(_{1,3})(?=\S)(.+?)(?<=\S)\1(?!\w)", r"\2", plain)
    text = "".join(p for i, p in enumerate(parts) if i % 3 != 1).strip().lower()
    kept = (c for c in text if c in " -_" or unicodedata.category(c)[0] in "LMN")
    return "".join(kept).replace(" ", "-")


@lru_cache(maxsize=None)
def anchors(path):
    text = path.read_text(encoding="utf-8")
    text = re.sub(r"\A---\n.*?\n---\n", blank, text, flags=re.S)  # front matter
    text = COMMENT.sub(blank, without_fences(text))
    found = set()
    for match in HEADING.finditer(text):
        name = base = slug(match[match.lastgroup])
        count = 0
        while name in found:
            count += 1
            name = f"{base}-{count}"
        found.add(name)
    for tag in TAG.finditer(text):
        for attribute in ATTRIBUTE.finditer(tag[0]):
            if attribute[1].lower() in ("id", "name") and attribute[2]:
                found.add(attribute[2].strip("\"'"))
    return found


def exists(root, path):
    """Like Path.exists inside root, but case counts, as it does on GitHub."""
    if path != root and root not in path.parents:
        return False
    here = root
    for part in path.relative_to(root).parts:
        if not here.is_dir() or part not in os.listdir(here):
            return False
        here = here / part
    return True


def dead_links(root):
    anchors.cache_clear()
    bad = []
    for page in pages(root):
        for number, target in links(page.read_text(encoding="utf-8")):
            if re.match(r"[A-Za-z][\w+.-]*:|//", target):
                continue
            name, _, heading = target.partition("#")
            name = unquote(name.partition("?")[0])
            if not name:
                path = page
            else:
                base = root if name.startswith("/") else page.parent
                path = Path(os.path.normpath(base / name.lstrip("/")))
            if not exists(root, path):
                why = "no such file"
            elif heading and path.suffix == ".md" and unquote(heading) not in anchors(path):
                why = "no such heading"
            else:
                continue
            bad.append(f"{page.relative_to(root)}:{number}: {target} ({why})")
    return bad


class DocumentPaths(unittest.TestCase):
    def test_local_links_resolve(self):
        self.assertIn(ROOT / ".github" / "pull_request_template.md", pages(ROOT))
        bad = dead_links(ROOT)
        self.assertFalse(bad, "Dead links:\n" + "\n".join(bad))

    def test_published_references_survive_cleanup(self):
        paths = pages(ROOT)
        for folder in ("docs", "reference"):
            for suffix in ("json", "jsonl", "txt", "csv", "html"):
                paths.extend((ROOT / folder).rglob("*." + suffix))
        self.assertIn(ROOT / "docs" / "speech-decision.md", paths)
        bad = [
            f"{path.relative_to(ROOT)}:{n}"
            for path in sorted(paths)
            for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1)
            if TEMP.search(line)
        ]
        self.assertFalse(bad, "Temporary evidence paths:\n" + "\n".join(bad))


if __name__ == "__main__":
    unittest.main()
