"""The link check in test_document_paths.py, run on made-up page trees."""

import tempfile
import unittest
from pathlib import Path

import test_document_paths as check


class Links(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()

    def write(self, name, text=""):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def dead(self):
        return check.dead_links(self.root)

    def test_dead_file_link_in_each_form_and_folder(self):
        self.write("README.md", "[a](docs/gone.md)\n![b](\nno.png 'title')\n")
        self.write("SUPPORT.md", "[c][r]\n\n[r]: <gone two.md> \"title\"\n")
        self.write(".github/pull_request_template.md", "[![d](x.svg)](../y.md)\n")
        self.write("corpus/voice/README.md", '<a href="/z.wav">z</a>\n')
        self.write("reference/a.md", "[out](../../outside.md)\n")
        self.write("docs/a.md", "[case](../readme.md)\n")
        self.assertEqual(
            sorted(self.dead()),
            sorted([
                ".github/pull_request_template.md:1: x.svg (no such file)",
                ".github/pull_request_template.md:1: ../y.md (no such file)",
                "README.md:1: docs/gone.md (no such file)",
                "README.md:3: no.png (no such file)",
                "SUPPORT.md:3: gone two.md (no such file)",
                "corpus/voice/README.md:1: /z.wav (no such file)",
                "docs/a.md:1: ../readme.md (no such file)",
                "reference/a.md:1: ../../outside.md (no such file)",
            ]),
        )

    def test_dead_heading_link(self):
        self.write("README.md", "[a](docs/b.md#gone) [b](#Here)\n\n# Here\n")
        self.write("docs/b.md", "# Kept\n\n```\n# Gone\n```\n")
        self.assertEqual(
            self.dead(),
            [
                "README.md:1: docs/b.md#gone (no such heading)",
                "README.md:1: #Here (no such heading)",
            ],
        )

    def test_heading_anchors_follow_github(self):
        self.write(
            "docs/b.md",
            "# A `_b_` of [c](b.md), and_d _e_: f/g!\n"
            "## Two  spaces - é <sub>x</sub> ##\n"
            "Under a line\n---\n"
            '<h1 align="center">\n  In HTML\n</h1>\n'
            '<a name="by-hand"></a>\n',
        )
        anchors = [
            "a-_b_-of-c-and_d-e-fg",
            "two--spaces---%C3%A9-x",
            "under-a-line",
            "in-html",
            "by-hand",
        ]
        anchors.append("a-b-of-c-and_d-e-fg")  # the code span keeps its underscores
        self.write("README.md", "".join(f"[x](docs/b.md#{a})\n" for a in anchors))
        self.assertEqual(self.dead(), [f"README.md:6: docs/b.md#{anchors[-1]} (no such heading)"])

    def test_repeated_heading(self):
        self.write("docs/b.md", "# Run\n## Run\n## Run\n")
        self.write("README.md", "[a](docs/b.md#run) [b](docs/b.md#run-2)\n[c](docs/b.md#run-3)\n")
        self.assertEqual(self.dead(), ["README.md:2: docs/b.md#run-3 (no such heading)"])

    def test_code_and_comments_hold_no_links(self):
        self.write(
            "README.md",
            "```\n[a](gone.md)\n```\n"
            "  ~~~~md\n~~~\n[b](gone.md)\n  ~~~~\n"
            "`[c](gone.md)` and ``a ` [d](gone.md)``\n"
            "<!-- [e](gone.md) -->\n"
            "[`f`](after.md)\n",
        )
        self.assertEqual(self.dead(), ["README.md:10: after.md (no such file)"])

    def test_html_picture_block(self):
        self.write("docs/dark.svg")
        self.write("docs/light.svg")
        self.write(
            "README.md",
            "<picture>\n"
            '  <source media="(prefers-color-scheme: dark)"\n'
            '          srcset="docs/dark.svg, docs/big.svg 2x">\n'
            '  <img alt="a > b" data-src="not-a-link" src="docs/light.svg">\n'
            "  <img src='docs/none.svg'>\n"
            "</picture>\n",
        )
        self.assertEqual(
            self.dead(),
            [
                "README.md:3: docs/big.svg (no such file)",
                "README.md:5: docs/none.svg (no such file)",
            ],
        )

    def test_web_addresses_and_good_links_pass(self):
        self.write("docs/a b.md", "# Top\n")
        self.write(
            "README.md",
            "[a](https://example.invalid/x#y) [b](mailto:a@example.invalid) <https://example.invalid>\n"
            "[c](docs/a%20b.md#top) [d](<docs/a b.md>) [e](docs) [f](docs/)\n"
            "[^1]: a footnote\n"
            "[g](docs/gone.md)\n",
        )
        self.assertEqual(self.dead(), ["README.md:4: docs/gone.md (no such file)"])


if __name__ == "__main__":
    unittest.main()
