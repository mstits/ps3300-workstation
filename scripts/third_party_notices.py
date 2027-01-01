#!/usr/bin/env python3
"""Write THIRD-PARTY-NOTICES: the crates and other code behind the Mac app, with their licence texts.

    python3 scripts/third_party_notices.py

Run it after a change to Cargo.lock, on a Mac that has already built the app: it asks cargo for the
list of crates with --offline and copies the licence files from the crates' own folders. It
downloads nothing. The same Cargo.lock gives the same bytes. test_third_party_notices.py fails
when the file was made from another lock file.

--tree FILE and --metadata FILE read saved cargo output in place of running cargo (see COMMANDS).
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "THIRD-PARTY-NOTICES"
TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin")
COMMANDS = {
    # What the app is built from, without the crates only the tests use.
    "tree": ["cargo", "tree", "--locked", "--offline", "-p", "ps3300-app", "-e", "normal",
             "--prefix", "none", "-f", "{p}", *(a for t in TARGETS for a in ("--target", t))],
    # Where each crate's folder is, with its licence field and authors.
    "metadata": ["cargo", "metadata", "--format-version", "1", "--locked", "--offline",
                 *(a for t in TARGETS for a in ("--filter-platform", t))],
}
LICENCE_FILE = re.compile(r"(licen[cs]e|copying|notice|copyright|unlicen[cs]e|ofl|ufl)([-_.].*)?$", re.I)
FONTS = (".ttf", ".otf", ".ttc", ".woff", ".woff2")
RULE = "=" * 80
LOCK_LINE = "Made from the packages in Cargo.lock with SHA-256 "

HEAD = """\
THIRD-PARTY NOTICES FOR PS-3300 WORKSTATION

PS-3300 Workstation is under the MIT licence in the file LICENSE. It builds on
work by other people, listed here with its licences.

What this file covers: every Rust crate compiled into the app for macOS, on
Apple silicon and on Intel, macros included, the fonts one of them carries, one
table and some numbers made from other people's recordings, and the sample code
whose design the audio driver PS-3300 Call follows. It gives each crate's own
licence field, the licence files in its package and the texts that lie beside
its fonts.

What it does not cover:
- Crates used only by the tests or only by a build on Linux.
- The Rust standard library, which is also compiled in. It is under MIT or
  Apache-2.0, copyright The Rust Project Developers. The Rust toolchain that
  builds the app lists its parts in share/doc/rust/COPYRIGHT-library.html.
- Frameworks and tools that are part of macOS.
- Copyright lines that stand only inside a crate's source or data files.

Where a crate offers a choice, this project uses it under MIT if MIT is offered,
and under Apache-2.0 if not. The exception is egui-wgpu, a changed copy, used
under Apache-2.0. A GPL text offered as another choice is left out.

The vowel table in the app, voice_match_vowels.json, was made from VocalSet
alone, a set of recordings of singers. Sung notes became settings for the synth.
No recording from VocalSet is in the app.
- VocalSet 1.2, by Wilkins, Seetharaman, Wahl and Pardo, is under CC BY 4.0.
  https://doi.org/10.5281/zenodo.1442513
  https://creativecommons.org/licenses/by/4.0/

Some numbers in the app's code were set or fitted on recordings of GTSinger, a
second set of singers, together with VocalSet or other recordings:
- In crates/ps3300-core/src/policy.rs, the plain singing that head voice and fry
  are read against (VOICING_PRIOR_KEY, VOICING_PRIOR), the weights and the switch
  points of head voice (VOICE_HEAD_WEIGHTS, VOICE_HEAD_SWITCH), the switch points
  of fry (VOICE_FRY_SWITCH), where a voice stands on its note (SUNG_OWN_WINDOW_S,
  SUNG_OWN_SETTLE_S, SUNG_OWN_PULL), and the thresholds of breathiness
  (SING_BREATH_SPREADS, SUNG_BREATH_MIN_IQR, SUNG_BREATH_AIR_BINS,
  SUNG_BREATH_CPP_BINS).
- In crates/ps3300-core/src/voice_match.rs, the middles and the travel of Match's
  three bands (BAND_MIDDLES_DB, BAND_TRAVEL_DB).
- In crates/ps3300-audio/src/voice.rs, the flatness that tells an unvoiced sound
  (UNVOICED_HF_FLATNESS) and the top of the spectrum the cepstral peak is read
  from (CPP_TOP_HZ).
GTSinger is by Yu Zhang, Changhao Pan, Wenxiang Guo, Ruiqi Li, Zhiyuan Zhu,
Jialei Wang, Wenhao Xu, Jingyu Lu, Zhiqing Hong, Chuxin Wang, LiChao Zhang,
Jinzheng He, Ziyue Jiang, Yuxin Chen, Chen Yang, Jiecheng Zhou, Xinyu Cheng and
Zhou Zhao. It is under CC BY-NC-SA 4.0, which does not allow commercial use.
  https://github.com/GTSinger/GTSinger
  https://arxiv.org/abs/2409.13832
  https://creativecommons.org/licenses/by-nc-sa/4.0/
The MIT licence covers the code; no recording and no excerpt of GTSinger is in
the tree; as far as GTSinger's licence reaches those numbers, they are offered
under its terms.

This file is written by scripts/third_party_notices.py. Do not edit it by hand.
"""

MISSING = """\
The packages of these crates hold no licence file for the crate's own code. Their
manifests name the licence and the authors shown here. The general texts of MIT
and Apache-2.0 follow in the last two entries of this file. A crate that is also
in the list above has licence files there for the fonts it carries.
"""

MIT_TERMS = """\
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""

MIT = f"""\
MIT License

Copyright (c) the authors named for each crate above

{MIT_TERMS}"""

# Code that is not a Rust package: a title, how it relates to this project, and its licence text.
# The sample's licence file has the words of MIT_TERMS, with other line breaks.
OTHER_CODE = [("""\
Apple's sample code "Creating an Audio Server Driver Plug-in" (NullAudio.c)""", """\
Related file here: driver/PS3300Call.c, the audio driver PS-3300 Call.
The driver's design follows the sample in these points: the clock behind the
zero time stamp, the start of IO, the change of the sample rate, and the size of
the ring and of the time stamp period.
https://developer.apple.com/documentation/coreaudio/creating-an-audio-server-driver-plug-in""", f"""\
Copyright © 2024 Apple Inc.

{MIT_TERMS}""")]


def lock_digest(lock_text):
    """One hash over the packages that come from outside. A new version number of this project's
    own crates does not change it."""
    packages = [p for p in tomllib.loads(lock_text)["package"] if "source" in p]
    rows = sorted(f"{p['name']} {p['version']} {p.get('checksum', '')}" for p in packages)
    return hashlib.sha256("\n".join(rows).encode()).hexdigest()


def crates_in(tree_text):
    """The (name, version) pairs in `cargo tree --prefix none -f {p}` output."""
    found = set()
    for line in tree_text.splitlines():
        if line.strip():
            name, version = line.split()[:2]
            found.add((name, version.removeprefix("v")))
    return found


def tidy(text):
    lines = [line.rstrip() for line in text.replace("\r\n", "\n").replace("\r", "\n").split("\n")]
    return "\n".join(lines).strip("\n")


def licence_files(folder):
    """Every licence file in a crate's folder, tests left out, by its path in the folder."""
    found = {}
    for base, folders, files in os.walk(folder):
        folders[:] = sorted(d for d in folders if d not in ("tests", "examples", "benches", "target"))
        for name in sorted(files):
            if LICENCE_FILE.match(name) and not name.endswith((".rs", ".spdx")) and "gpl" not in name.lower():
                path = Path(base, name)
                text = tidy(path.read_text(encoding="utf-8"))
                if text:
                    found[path.relative_to(folder).as_posix()] = text
    return found


def font_texts(folder):
    """The other .txt files that lie beside a font. A font's licence can be named after the font."""
    found = {}
    for path in sorted(folder.rglob("*.txt")):
        beside_a_font = any(p.suffix.lower() in FONTS for p in path.parent.iterdir())
        if beside_a_font and not LICENCE_FILE.match(path.name):
            found[path.relative_to(folder).as_posix()] = tidy(path.read_text(encoding="utf-8"))
    return found


def notices(tree_text, metadata, lock_text, apache):
    wanted = crates_in(tree_text)
    packages = {(p["name"], p["version"]): p for p in metadata["packages"]}
    lost = sorted(wanted - packages.keys())
    if lost:
        raise SystemExit(f"cargo metadata does not list: {lost}")
    texts, used_by, crates, rows, missing = {}, {}, [], [], []

    def number_texts(label, numbers, files):
        for text in files.values():
            # Copies that differ only in spacing are one text.
            same = " ".join(text.split())
            number = texts.setdefault(same, (len(texts) + 1, text))[0]
            if number not in numbers:
                numbers.append(number)
                used_by.setdefault(number, []).append(label)

    for key in sorted(wanted):
        package = packages[key]
        if package["source"] is None and package["name"].startswith("ps3300-"):
            continue
        label = f"{key[0]} {key[1]}"
        if not package["license"]:
            raise SystemExit(f"{label} has no licence field: read its files and decide by hand")
        folder = Path(package["manifest_path"]).parent
        files, numbers = licence_files(folder), []
        number_texts(label, numbers, files)
        crates.append((label, package, folder, files, numbers))
    for label, package, folder, files, numbers in crates:
        # Numbered after every crate's licence files, at the end of the texts.
        number_texts(label, numbers, font_texts(folder))
        changed = used = ""
        if package["source"] is None:
            changed, used = " (a changed copy, see vendor/egui-wgpu)", ", used under Apache-2.0"
        if numbers:
            rows.append(f"{label}{changed}\n    {package['license']}{used}; texts {', '.join(map(str, numbers))}")
        # A licence file in a folder below covers what lies in that folder.
        if not any("/" not in name for name in files):
            authors = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in package["authors"])
            missing.append(f"{label}{changed}\n    {package['license']}; authors: {authors or 'none named'}")
    out = [HEAD, f"{LOCK_LINE}{lock_digest(lock_text)}.\n",
           f"{RULE}\nCODE THAT IS NOT A RUST PACKAGE ({len(OTHER_CODE)})\n{RULE}\n",
           *(f"{title}\n\n{relation}\n\n{text}\n" for title, relation, text in OTHER_CODE),
           f"{RULE}\nCRATES ({len(rows)} with licence files)\n{RULE}\n", "\n".join(rows) + "\n",
           f"{RULE}\nCRATES WITHOUT A LICENCE FILE FOR THEIR OWN CODE ({len(missing)})\n{RULE}\n", MISSING, "\n".join(missing) + "\n",
           f"{RULE}\nLICENCE TEXTS\n{RULE}\n"]
    for number, text in sorted(texts.values()):
        out.append(f"{RULE}\nText {number}, from: {', '.join(used_by[number])}\n{RULE}\n\n{text}\n")
    for title, text in (("MIT", MIT), ("Apache-2.0", tidy(apache))):
        out.append(f"{RULE}\nGeneral text of {title}, for the crates without a licence file\n{RULE}\n\n{text}\n")
    return "\n".join(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--tree", type=Path)
    parser.add_argument("--metadata", type=Path)
    parser.add_argument("-o", "--output", type=Path, default=OUTPUT)
    args = parser.parse_args()

    def answer(name):
        saved = getattr(args, name)
        if saved:
            return saved.read_text(encoding="utf-8")
        return subprocess.run(COMMANDS[name], cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout

    text = notices(answer("tree"), json.loads(answer("metadata")),
                   (ROOT / "Cargo.lock").read_text(encoding="utf-8"),
                   (ROOT / "vendor/egui-wgpu/LICENSE-APACHE").read_text(encoding="utf-8"))
    args.output.write_text(text, encoding="utf-8")
    print(f"wrote {args.output.name}", file=sys.stderr)


if __name__ == "__main__":
    main()
