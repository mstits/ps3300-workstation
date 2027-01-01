"""Offline checks of the notices script on made-up crates, and of the file it wrote. No cargo runs."""
import hashlib
from pathlib import Path
import re
import tempfile
import unittest

import third_party_notices as tpn

ROOT = Path(__file__).resolve().parents[1]
MIT_ONE = "MIT License\n\nCopyright (c) 2020 One\n\nPermission is hereby granted"
LOCK = '[[package]]\nname = "one"\nversion = "1.0.0"\nsource = "registry"\nchecksum = "aa"\n'
# The licence file of Apple's sample, copyright line included, with each run of white space as one space.
SAMPLE_LICENCE_SHA256 = "d0f3de2d3f7f96e1b7b8ac0fd81945d225ec3cf6e1b7ea5c064c0a362af71cb4"
DESIGN_POINTS = ("in these points: the clock behind the zero time stamp, the start of IO, the change of the "
                 "sample rate, and the size of the ring and of the time stamp period.")
# The numbers in the app that were set or fitted on GTSinger's recordings, by the code's own comments and
# reference/measured-response.md.
GTSINGER_NUMBERS = {
    "crates/ps3300-core/src/policy.rs": (
        "VOICING_PRIOR_KEY", "VOICING_PRIOR", "VOICE_HEAD_WEIGHTS", "VOICE_HEAD_SWITCH", "VOICE_FRY_SWITCH",
        "SUNG_OWN_WINDOW_S", "SUNG_OWN_SETTLE_S", "SUNG_OWN_PULL", "SING_BREATH_SPREADS", "SUNG_BREATH_MIN_IQR",
        "SUNG_BREATH_AIR_BINS", "SUNG_BREATH_CPP_BINS"),
    "crates/ps3300-core/src/voice_match.rs": ("BAND_MIDDLES_DB", "BAND_TRAVEL_DB"),
    "crates/ps3300-audio/src/voice.rs": ("UNVOICED_HF_FLATNESS", "CPP_TOP_HZ"),
}


class Notices(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.registry = Path(temporary.name)
        self.packages = []
        self.crate("one", "MIT OR GPL-2.0-only", {"LICENSE-MIT": MIT_ONE, "LICENSE-GPLv2": "GPL words"})
        # The same text with other line ends and spacing.
        self.crate("two", "MIT", {"license": MIT_ONE.replace("\n", "\r\n") + "  \r\n"})
        self.crate("fonts", "MIT AND OFL-1.1", {"LICENSE": "Fonts crate words", "fonts/OFL.txt": "Font words",
                                               "tests/COPYRIGHT": "Test words", "src/license.rs": "code"})
        self.crate("bare", "Apache-2.0", {}, authors=["Ann Author <ann@example.com>"])
        self.crate("ps3300-core", "MIT", {}, source=None)
        self.tree = "".join(f"{p['name']} v{p['version']}\n" for p in self.packages) + "\none v1.0.0 (*)\n"

    def crate(self, name, licence, files, source="registry", authors=()):
        folder = self.registry / name
        for rel, text in {"Cargo.toml": "", **files}.items():
            path = folder / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(text.encode())
        self.packages.append({"name": name, "version": "1.0.0", "license": licence, "source": source,
                              "authors": list(authors), "manifest_path": str(folder / "Cargo.toml")})

    def made(self, **changes):
        given = {"tree_text": self.tree, "metadata": {"packages": self.packages}, "lock_text": LOCK,
                 "apache": "Apache words", **changes}
        return tpn.notices(**given)

    def test_the_same_crates_give_the_same_bytes_in_any_order(self):
        first = self.made()
        backwards = "\n".join(reversed(self.tree.splitlines()))
        self.assertEqual(first, self.made(tree_text=backwards, metadata={"packages": self.packages[::-1]}))

    def test_each_licence_text_stands_once_and_names_its_crates(self):
        text = self.made()
        self.assertEqual(text.count("Copyright (c) 2020 One"), 1)
        self.assertRegex(text, r"Text \d+, from: one 1.0.0, two 1.0.0\n")
        for words in ("Fonts crate words", "Font words"):
            self.assertIn(words, text)
        for words in ("GPL words", "Test words", "ps3300-core 1.0.0"):
            self.assertNotIn(words, text)

    def test_a_crate_without_a_licence_file_is_named_with_its_authors(self):
        text = self.made()
        self.assertIn("LICENCE FILE FOR THEIR OWN CODE (1)", text)
        self.assertIn("bare 1.0.0\n    Apache-2.0; authors: Ann Author\n", text)
        self.assertNotIn("ann@example.com", text)
        self.assertIn("Apache words", text)

    def test_the_texts_beside_a_font_are_taken_whatever_their_names(self):
        self.crate("glyphs", "MIT AND OFL-1.1", {"fonts/OFL.txt": "Glyph OFL words", "fonts/Plain.ttf": "font",
                                                "fonts/Plain-Regular.txt": "Plain font words",
                                                "data/table.txt": "Table words"}, authors=["Bea Author"])
        text = self.made(tree_text=self.tree + "glyphs v1.0.0\n")
        self.assertRegex(text, r"Text \d+, from: glyphs 1.0.0\n=+\n\nPlain font words\n")
        self.assertRegex(text, r"glyphs 1.0.0\n    MIT AND OFL-1.1; texts \d+, \d+\n")
        self.assertNotIn("Table words", text)
        # The licence of a font is not the licence of the crate's own code.
        self.assertIn("LICENCE FILE FOR THEIR OWN CODE (2)", text)
        self.assertIn("glyphs 1.0.0\n    MIT AND OFL-1.1; authors: Bea Author\n", text)

    def test_a_crate_nobody_can_place_stops_the_script(self):
        with self.assertRaisesRegex(SystemExit, "does not list"):
            self.made(tree_text=self.tree + "stranger v2.0.0\n")
        self.packages[0]["license"] = None
        with self.assertRaisesRegex(SystemExit, "one 1.0.0 has no licence field"):
            self.made()

    def test_the_kept_file_was_made_from_this_lock_file(self):
        lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
        kept = (ROOT / "THIRD-PARTY-NOTICES").read_text(encoding="utf-8")
        self.assertIn(tpn.LOCK_LINE + tpn.lock_digest(lock), kept,
                      "Cargo.lock changed: run python3 scripts/third_party_notices.py")
        self.assertTrue(kept.startswith(tpn.HEAD), "the opening changed: run python3 scripts/third_party_notices.py")
        # The fonts in the window have licences of their own.
        for words in ("epaint_default_fonts", "SIL OPEN FONT LICENSE", "UBUNTU FONT LICENCE",
                      "Source Foundry Authors", "BITSTREAM VERA LICENSE", "John Slegers"):
            self.assertIn(words, kept)
        self.assertIsNone(re.search(r"/Users/|/home/", kept))

    def test_the_kept_file_says_which_licence_the_changed_copy_is_used_under(self):
        kept = (ROOT / "THIRD-PARTY-NOTICES").read_text(encoding="utf-8")
        self.assertRegex(kept, r"egui-wgpu 0\.38\.0 \(a changed copy, see vendor/egui-wgpu\)\n"
                               r"    MIT OR Apache-2\.0, used under Apache-2\.0; texts \d+\n")

    def test_the_kept_file_credits_the_recordings_behind_the_vowel_table(self):
        """The table is solved from VocalSet alone, and all four places that name its source say so."""
        source = (ROOT / "crates/ps3300-core/src/voice_match.rs").read_text(encoding="utf-8")
        comment = source.split("const VOWELS:")[0].split("\n\n")[-1]
        kept = (ROOT / "THIRD-PARTY-NOTICES").read_text(encoding="utf-8")
        notice = kept[kept.index("The vowel table in the app"):].split("\n\n")[0]
        credits = (ROOT / "docs/credits.md").read_text(encoding="utf-8")
        row = next(line for line in credits.splitlines() if line.startswith("| [The vowel table]"))
        section = credits[:credits.index(row)].split("\n## ")[-1].split("\n")[0]
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        item = next(i for i in readme.split("\n- ") if i.startswith("[VocalSet"))
        self.assertEqual(section, "VocalSet")
        for where, text in (("source", comment), ("notices", notice), ("readme", item)):
            with self.subTest(where=where):
                self.assertIn("VocalSet", text)
        for where, text in (("source", comment), ("notices", notice), ("credits", row), ("readme", item)):
            with self.subTest(where=where):
                self.assertNotIn("GTSinger", text)
        self.assertIn("vowel table", item)
        self.assertIn("VocalSet alone", " ".join(notice.split()))
        self.assertIn("licenses/by/4.0/", notice)

    def test_every_page_credits_gtsinger_for_the_numbers_set_on_it(self):
        """The notices and the Credits page name each number by its constant, and each is in the code."""
        kept = (ROOT / "THIRD-PARTY-NOTICES").read_text(encoding="utf-8")
        credits = (ROOT / "docs/credits.md").read_text(encoding="utf-8")
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        parts = {
            "notices": kept[kept.index("Some numbers in the app's code"):].split("\n\n")[0],
            "credits": credits.split("\n## GTSinger\n")[1].split("\n## ")[0],
            "readme": next(i for i in readme.split("\n- ") if i.startswith("[GTSinger")),
        }
        terms = ("The MIT licence covers the code; no recording and no excerpt of GTSinger is in the tree; as far "
                 "as GTSinger's licence reaches those numbers, they are offered under its terms.")
        for where, part in parts.items():
            with self.subTest(where=where):
                self.assertIn(terms, " ".join(part.split()))
                self.assertIn("licenses/by-nc-sa/4.0/", part)
                self.assertIn("github.com/GTSinger/GTSinger", part)
                self.assertIn("Yu Zhang", part)
        for path, names in GTSINGER_NUMBERS.items():
            source = (ROOT / path).read_text(encoding="utf-8")
            for name in names:
                with self.subTest(name=name):
                    self.assertRegex(source, rf"pub const {name}:")
                    self.assertRegex(parts["notices"], rf"\b{name}\b")
                    self.assertIn(f"`{name}`", parts["credits"])
        for where in ("notices", "credits"):
            named = set(re.findall(r"\b[A-Z]+(?:_[A-Z0-9]+)+\b", parts[where]))
            self.assertEqual(named, {n for names in GTSINGER_NUMBERS.values() for n in names})

    def test_the_sample_behind_the_audio_driver_has_its_notice(self):
        kept = (ROOT / "THIRD-PARTY-NOTICES").read_text(encoding="utf-8")
        parts = {}
        for where, text in (("made", self.made()), ("kept", kept)):
            with self.subTest(where=where):
                self.assertIn("CODE THAT IS NOT A RUST PACKAGE (1)\n", text)
                parts[where] = text.split("CODE THAT IS NOT A RUST PACKAGE (1)\n")[1].split("\nCRATES (")[0]
                part = " ".join(parts[where].split())
                for words in ('"Creating an Audio Server Driver Plug-in" (NullAudio.c)', "driver/PS3300Call.c",
                              DESIGN_POINTS, "Copyright © 2024 Apple Inc. Permission is hereby granted"):
                    self.assertIn(words, part)
                licence = part[part.index("Copyright ©"):].rstrip("= ")
                self.assertEqual(hashlib.sha256(licence.encode()).hexdigest(), SAMPLE_LICENCE_SHA256,
                                 "the words of the sample's licence changed")
        self.assertEqual(parts.get("made"), parts.get("kept"), "run python3 scripts/third_party_notices.py")
        self.assertIn("audio driver PS-3300 Call", " ".join(tpn.HEAD.split()))

    def test_the_driver_header_names_the_sample_and_points_to_its_notice(self):
        source = (ROOT / "driver/PS3300Call.c").read_text(encoding="utf-8")
        header = " ".join(source.split("*/")[0].replace("\n *", " ").split())
        self.assertIn('"Creating an Audio Server Driver Plug-in" (NullAudio.c)', header)
        self.assertIn(DESIGN_POINTS, header)
        self.assertIn("THIRD-PARTY-NOTICES at the root of this repository", header)
        self.assertNotIn("sample in Apple's SDK", header)

    def test_only_outside_packages_move_the_lock_digest(self):
        own = '[[package]]\nname = "ps3300-core"\nversion = "%s"\n'
        digest = tpn.lock_digest(LOCK + own % "0.1.0")
        self.assertEqual(digest, tpn.lock_digest(LOCK + own % "0.2.0"))
        self.assertNotEqual(digest, tpn.lock_digest(LOCK.replace("1.0.0", "1.0.1") + own % "0.1.0"))


if __name__ == "__main__":
    unittest.main()
