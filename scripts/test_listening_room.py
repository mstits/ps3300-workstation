"""Offline checks for the player guide. Run python3 scripts/test_listening_room.py.

Include the muted browser test with an installed Chrome and cached Playwright:
PS3300_LISTENING_BROWSER=chrome uv run --offline --with playwright python scripts/test_listening_room.py
"""
import contextlib
from html.parser import HTMLParser
import io
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

import listening_room as room


class Tags(HTMLParser):
    def __init__(self, html):
        super().__init__()
        self.audio = []
        self.cues = []
        self.stops = []
        self.feed(html)

    def handle_starttag(self, tag, attrs):
        if tag == "audio":
            self.audio.append(dict(attrs))
        elif tag == "button":
            button = dict(attrs)
            if "data-stop" in button:
                self.stops.append(button)
            else:
                self.cues.append(button)


class ListeningRoom(unittest.TestCase):
    samples = tuple(room.ROOT / "corpus" / "voice" / (s + ".wav") for s in ("sing1", "sing1b", "paired_A"))

    def session(self, root, name, *, seconds=10, **changes):
        folder = Path(root) / name
        folder.mkdir(exist_ok=True)
        # Match FileTake's mono float WAVEFORMATEXTENSIBLE layout. Sparse silence only.
        size = 48000 * seconds * 4
        with (folder / "synth.wav").open("wb") as f:
            f.write(struct.pack("<4sI8sIHHIIHHHHI16s4sI", b"RIFF", 60 + size, b"WAVEfmt ", 40,
                                65534, 1, 48000, 192000, 4, 32, 22, 32, 1,
                                bytes.fromhex("0300000000001000800000aa00389b71"), b"data", size))
            f.truncate(68 + size)
        stem = dict(name="synth", file="synth.wav", sample_rate=48000, samples=48000 * seconds,
                    lost_samples=0, reached_cap=False)
        stem.update(changes)
        manifest = dict(format="ps3300-session", version=1, name=name, state="stopped",
                        stems=[dict(name="mic", file="mic.wav"), stem])
        (folder / "manifest.json").write_text(json.dumps(manifest))
        return folder

    def test_keys_links_only_two_synth_tracks_with_independent_cues(self):
        with tempfile.TemporaryDirectory() as root:
            a = self.session(root, "Low")
            b = self.session(root, "second", lost_samples=17, trouble="private device", reached_cap=True)
            out = Path(root) / "listen.html"
            label = 'Bright <b>"A" & more'
            with patch.object(sys, "argv", ["listening_room.py", "--keys", label, str(a),
                                          "My voice", str(b / "synth.wav"), "--keys-cue", "1.5", "2", "8",
                                          "--out", str(out)]):
                room.main()
            html = out.read_text()
            tags = Tags(html)
            self.assertEqual([t["src"] for t in tags.audio[:2]],
                             [(d / "synth.wav").resolve().as_uri() for d in (a, b)])
            self.assertEqual([t["aria-label"] for t in tags.audio[:2]], ["Take A " + label, "Take B My voice"])
            whole = [t for t in tags.cues if "data-part" not in t]
            self.assertEqual([float(t["data-start"]) for t in whole[:2]], [1.5, 2])
            self.assertEqual([float(t["data-seconds"]) for t in whole[:2]], [8, 8])
            self.assertIn("Bright &lt;b&gt;&quot;A&quot; &amp; more", html)
            for text in ("mic.wav", "private device", "Voice reference", "autoplay"):
                self.assertNotIn(text, html)
            second = html.split("</article>")[1]
            for text in ("17 lost samples", "input trouble", "recording limit"):
                self.assertIn(text, second)
                self.assertNotIn(text, html.split("</article>")[0])
            pair = ("A", a, "B", b)
            repeat = Tags(room.page(keys=[pair, pair]))
            self.assertEqual([t["data-seconds"] for t in repeat.cues[:4]], ["5"] * 4)
            self.assertEqual([t["data-start"] for t in repeat.cues[:4]], ["0"] * 4)

    def test_keys_name_input_faults_only_on_the_affected_synth_take(self):
        with tempfile.TemporaryDirectory() as root:
            gap = self.session(root, "first", trouble="1 input gap (about 320 frames missing).")
            error = self.session(root, "second", trouble="2 stream errors.")
            both = self.session(root, "third", lost_samples=17, reached_cap=True,
                                trouble="Private device. 2 input gaps, 1 stream error.")
            clean = self.session(root, "fourth")
            manifest = clean / "manifest.json"
            info = json.loads(manifest.read_text())
            info["stems"][0].update(trouble="1 input gap", lost_samples=99, reached_cap=True)
            manifest.write_text(json.dumps(info))
            html = room.page(keys=[("A", gap, "B", error), ("C", clean, "D", both)])
            self.assertNotIn("Private device", html)
            cards = html.split("</article>")
            for index, reason in [(0, "input gap"), (1, "stream error"),
                                  (3, "17 lost samples · input gap · stream error · recording limit reached")]:
                with self.subTest(index=index):
                    self.assertIn(f'<small class="warning">Check timing · {reason}</small>', cards[index])
            self.assertNotIn('class="warning"', cards[2])

    def test_keys_exercise_cues_follow_each_start_and_stay_with_their_take(self):
        with tempfile.TemporaryDirectory() as root:
            a = self.session(root, "first session")
            b = self.session(root, 'second <folder> & "notes"')
            pair = ("Bright", a, "Low", b)
            html = room.page(keys=[pair, pair], keys_cues=[(1.5, 2, 8), (0, 0.75, 9)])
            self.assertEqual(len(Tags(html).stops), 2)
            for index, (take, character, folder, start) in enumerate([
                    ("A", "Bright", a, 1.5), ("B", "Low", b, 2),
                    ("A", "Bright", a, 0), ("B", "Low", b, .75)]):
                card = html.split("</article>")[index]
                with self.subTest(index=index):
                    parts = [t for t in Tags(card).cues if "data-part" in t]
                    self.assertEqual([float(t["data-start"]) for t in parts],
                                     [start, start + 3, start + 6])
                    self.assertEqual([float(t["data-seconds"]) for t in parts], [2, 2, 2])
                    self.assertEqual(len({t["aria-label"] for t in parts}), 3)
                    for t in parts:
                        self.assertIn(f"Take {take} {character}", t["aria-label"])
                    self.assertEqual([t["src"] for t in Tags(card).audio],
                                     [(folder / "synth.wav").resolve().as_uri()])
            self.assertIn("first session", html.split("</article>")[0])
            self.assertIn("second &lt;folder&gt; &amp; &quot;notes&quot;", html.split("</article>")[1])
            self.assertNotIn("<folder>", html)

    def test_keys_short_cues_do_not_offer_the_eight_second_exercise(self):
        with tempfile.TemporaryDirectory() as root:
            a = self.session(root, "first session")
            b = self.session(root, "second session")
            for cues in [[], [(0, 0, 7.99)]]:
                html = room.page(keys=[("A", a, "B", b)], keys_cues=cues)
                tags = Tags(html)
                self.assertEqual(len(tags.stops), 1)
                self.assertEqual(len(tags.cues), 5)
                self.assertIn("first session", html.split("</article>")[0])
                self.assertIn("second session", html.split("</article>")[1])

    @contextlib.contextmanager
    def muted_page(self, driver, html):
        with driver.chromium.launch(channel=os.environ["PS3300_LISTENING_BROWSER"], headless=True,
                                    args=["--mute-audio", "--disable-audio-output",
                                          "--disable-background-networking"]) as browser:
            page = browser.new_page(offline=True)
            page.set_default_timeout(4000)
            page.goto(html.resolve().as_uri())
            page.evaluate("window.players = [...document.querySelectorAll('audio')];"
                          "for (const a of players) a.muted = true")
            yield page

    @unittest.skipUnless(os.environ.get("PS3300_LISTENING_BROWSER"), "opt in to the muted Playwright check")
    def test_a_shortened_excerpt_warns_on_first_load_and_on_a_repeat(self):
        from playwright.sync_api import expect, sync_playwright

        with tempfile.TemporaryDirectory() as root, sync_playwright() as driver:
            a, b = self.session(root, "first"), self.session(root, "second")
            html = Path(root) / "listen.html"
            html.write_text(room.page(keys=[("A", a, "B", b)], keys_cues=[(0, 0, 8)]), encoding="utf-8")
            self.session(root, "second", seconds=7)
            for width, height in [(900, 600), (1560, 980)]:
                with self.subTest(width=width), self.muted_page(driver, html) as page:
                    page.set_viewport_size({"width": width, "height": height})
                    card = page.locator(".keyboard article").nth(1)
                    status = card.get_by_role("status")
                    parts = card.locator("[data-part]")
                    for _ in range(2):
                        parts.last.click()
                        expect(status).to_contain_text("ends before")
                        page.wait_for_function("() => players[1].ended")
                        self.assertEqual(page.evaluate("players[1].currentTime"), 7)
                        self.assertIn("ends before", status.inner_text())
                        parts.nth(1).click()
                        page.wait_for_function("() => !players[1].paused && players[1].currentTime < 5")
                        self.assertEqual(status.inner_text(), "")

    @unittest.skipUnless(os.environ.get("PS3300_LISTENING_BROWSER"), "opt in to the muted Playwright check")
    def test_past_end_cue_stops_the_previous_excerpt_on_either_take(self):
        from playwright.sync_api import expect, sync_playwright

        with tempfile.TemporaryDirectory() as root, sync_playwright() as driver:
            a, b = self.session(root, "first"), self.session(root, "second")
            html = Path(root) / "listen.html"
            html.write_text("\n".join([
                room.HEAD, '<section class="keyboard">',
                room.player("Take A", "First", a / "synth.wav", True, (0, 8), keyboard=True),
                room.player("Take B", "Second", b / "synth.wav", True, (0, 8), keyboard=True),
                "</section>", room.FOOT,
            ]), encoding="utf-8")
            # The page links by name. Its last shortcut now starts beyond the new EOF.
            self.session(root, "second", seconds=5)
            with self.muted_page(driver, html) as page:
                late = page.locator("[data-part]").last
                status = page.get_by_role("status").last
                late.click()
                expect(status).to_contain_text("past the end")
                self.assertEqual(page.evaluate("players[1].duration"), 5)
                self.assertTrue(page.evaluate("players.every(a => a.paused)"))
                for i in (0, 1):
                    with self.subTest(previous_take=i):
                        earlier = page.locator("[data-seconds='8']").nth(i)
                        earlier.click()
                        page.wait_for_function("i => !players[i].paused && players[i].currentTime > 0", arg=i)
                        self.assertEqual(earlier.get_attribute("aria-current"), "true")
                        late.click()
                        self.assertIn("past the end", status.inner_text())
                        self.assertEqual(page.evaluate("players.map(a => a.paused)"), [True, True])
                        self.assertEqual(page.locator("[aria-current]").count(), 0)
                page.locator("article").last.locator("[data-part]").first.click()
                page.wait_for_function("() => !players[1].paused && players[1].currentTime > 0")
                self.assertEqual(status.inner_text(), "")

    @unittest.skipUnless(os.environ.get("PS3300_LISTENING_BROWSER"), "opt in to the muted Playwright check")
    def test_missing_wav_is_reported_and_a_new_cue_retries_the_file(self):
        from playwright.sync_api import expect, sync_playwright

        with tempfile.TemporaryDirectory() as root, sync_playwright() as driver:
            wav = self.session(root, "first") / "synth.wav"
            html = Path(root) / "listen.html"
            html.write_text("\n".join([
                room.HEAD, '<button data-stop>Stop</button>',
                room.player("Take A", "First", wav, True, (1.5, 8), keyboard=True),
                room.player("Reference", "No cue", wav), room.FOOT,
            ]), encoding="utf-8")
            moved = wav.rename(Path(root) / "moved.wav")
            with self.muted_page(driver, html) as page:
                self.assertEqual(page.locator("audio").evaluate_all("els => els.map(a => a.src)"),
                                 [wav.resolve().as_uri()] * 2)
                self.assertTrue(page.evaluate("players.every(a => a.paused && !a.error)"))
                cue = page.locator("[data-part]").nth(1)
                cue.click()
                player = page.locator("audio").first
                expect(player).to_have_js_property("networkState", 3)  # NETWORK_NO_SOURCE
                status = page.get_by_role("status")
                with self.subTest("cue"):
                    expect(status.first).to_contain_text("Cannot play this WAV")
                    self.assertIsNone(cue.get_attribute("aria-current"))
                page.evaluate("players[1].play().catch(() => {})")
                with self.subTest("native player"):
                    expect(status.last).to_contain_text("Cannot play this WAV")
                moved.rename(wav)
                self.assertTrue(page.evaluate("players.every(a => a.paused)"))
                cue.click()
                expect(player).to_have_js_property("readyState", 4)  # HAVE_ENOUGH_DATA
                expect(player).not_to_have_js_property("currentTime", 4.5)
                self.assertTrue(page.evaluate("!players[0].error && !players[0].paused && players[1].paused"))
                self.assertTrue(page.evaluate("players[0].currentTime > 4.5 && players[0].currentTime < 6.5"))
                self.assertEqual(cue.get_attribute("aria-current"), "true")
                self.assertEqual(status.first.inner_text(), "")
                self.assertIn("WAV", status.last.inner_text())
                page.locator("[data-stop]").click()
                self.assertTrue(page.evaluate("players.every(a => a.paused)"))

    def test_keys_refuses_a_second_claim_on_the_synth_track_before_saving(self):
        with tempfile.TemporaryDirectory() as root:
            a, b = self.session(root, "one"), self.session(root, "two")
            info = b / "manifest.json"
            manifest = json.loads(info.read_text())
            # Keep the legitimate synth row. A second row can claim its name
            # or point at the same file on a case-insensitive volume.
            conflicts = [("SYNTH", "mic.wav"), ("mic", "SyNtH.WaV"),
                         ("mic", "./synth.wav"), ("mic", "../two/synth.wav")]
            for i, (name, file) in enumerate(conflicts):
                with self.subTest(name=name, file=file):
                    out = Path(root) / f"listen-{i}.html"
                    argv = ["listening_room.py", "--keys", "A", str(a), "B", str(b), "--out", str(out)]
                    manifest["stems"][0].update(name=name, file=file)
                    info.write_text(json.dumps(manifest))
                    err = io.StringIO()
                    with patch.object(sys, "argv", argv), contextlib.redirect_stderr(err):
                        with self.assertRaises(SystemExit) as stop:
                            room.main()
                    self.assertEqual(stop.exception.code, 2)
                    self.assertIn("manifest.json", err.getvalue())
                    self.assertFalse(out.exists())

    def test_keys_needs_two_original_recordings_without_file_aliases(self):
        with tempfile.TemporaryDirectory() as root:
            a, b = self.session(root, "one"), self.session(root, "two")
            with self.assertRaisesRegex(ValueError, "different synth recordings"):
                room.page(keys=[("A", a, "B", a / "synth.wav")])
            alias = Path(root) / "other"
            alias.symlink_to(b, target_is_directory=True)
            with self.subTest("session link"), self.assertRaisesRegex(ValueError, "original"):
                room.page(keys=[("A", a, "B", alias / "synth.wav")])
            for name in ("synth.wav", "manifest.json"):
                file = b / name
                spare = b / "mic.wav"
                os.link(file, spare)
                with self.subTest(name=name), self.assertRaisesRegex(ValueError, "original"):
                    room.page(keys=[("A", a, "B", b)])
                spare.unlink()
                file.rename(spare)
                file.symlink_to(spare)
                with self.subTest(link=name), self.assertRaisesRegex(ValueError, "original"):
                    room.page(keys=[("A", a, "B", b)])
                file.unlink()
                spare.rename(file)
            self.assertIn("Keyboard takes", room.page(keys=[("A", a, "B", b)]))

    def test_keys_refuses_incomplete_or_misleading_comparisons(self):
        with tempfile.TemporaryDirectory() as root:
            a, b = self.session(root, "one"), self.session(root, "two")
            pair = ("A", a, "B", b)
            for cue in [(-1, 0, 5), (0, float("nan"), 5), (0, 0, 0), (0, 3, 8)]:
                with self.subTest(cue=cue), self.assertRaises(ValueError):
                    room.page(keys=[pair], keys_cues=[cue])
            with self.assertRaises(ValueError):
                room.page(keys_cues=[(0, 0, 1)])
            for bad in [(" ", a, "B", b), ("A", a, "B", a), ("A", a, "B", b / "mic.wav")]:
                with self.assertRaises(ValueError):
                    room.page(keys=[bad])
            for changes in [dict(file="mic.wav"), dict(samples=1), dict(sample_rate=44100),
                            dict(lost_samples=-1), dict(trouble=False)]:
                self.session(root, "two", **changes)
                with self.subTest(changes=changes), self.assertRaises(ValueError):
                    room.page(keys=[pair])
            self.session(root, "two")
            with (b / "synth.wav").open("r+b") as f:
                f.seek(4)
                f.write(bytes(4))
            with self.subTest("broken RIFF size"), self.assertRaises(ValueError):
                room.page(keys=[pair])
            self.session(root, "two")
            path = b / "manifest.json"
            manifest = json.loads(path.read_text())
            for bad in [[], dict(manifest, state="recording"), dict(manifest, name="one"),
                        dict(manifest, stems=manifest["stems"] * 2), dict(manifest, version=True)]:
                path.write_text(json.dumps(bad))
                with self.assertRaises(ValueError):
                    room.page(keys=[pair])
            path.unlink()
            with self.assertRaises(FileNotFoundError):
                room.page(keys=[pair])

    def test_practice_files_open_locally_and_wait_for_the_player(self):
        tags = Tags(room.page())
        self.assertEqual([a["src"] for a in tags.audio[-3:]], [p.resolve().as_uri() for p in self.samples])
        for audio in tags.audio:
            self.assertIn("controls", audio)
            self.assertNotIn("autoplay", audio)
            self.assertEqual(audio["preload"], "none")
            self.assertTrue(audio["aria-label"])
        self.assertEqual([float(b["data-start"]) for b in tags.cues[-3:]], [18.4, 14.1, 5.8])

    def test_library_separates_recorded_edits_returns_and_synthetic_practice(self):
        folder = room.ROOT / "docs/audio"
        files = ("release-home", "release-long", "release-return",
                 "resonator-home", "resonator-low", "resonator-return",
                 "spoken-f1-a", "spoken-f1-b", "spoken-m1-a", "spoken-m1-b",
                 "bright", "low")
        html = room.page()
        tags = Tags(html)
        self.assertEqual([a["src"] for a in tags.audio[:-3]],
                         [(folder / (name + ".wav")).resolve().as_uri() for name in files])
        self.assertEqual(len({t["aria-label"] for t in tags.cues}), 15)
        for i, setting in [(0, "717"), (3, "540")]:
            for offset, role in [(0, "Original"), (2, "Restored")]:
                label = tags.audio[i + offset]["aria-label"]
                self.assertIn(role, label)
                self.assertIn(setting, label)
        self.assertIn("Standard", tags.audio[6]["aria-label"])
        self.assertIn("Personal survey", tags.audio[7]["aria-label"])
        self.assertEqual([float(t["data-start"]) for t in tags.cues[6:10]], [1.8] * 4)
        for i, name in enumerate(("Bright", "Low"), start=10):
            self.assertIn(name, tags.audio[i]["aria-label"])
            self.assertEqual(float(tags.cues[i]["data-start"]), 0)
        self.assertEqual(len(tags.stops), 1)
        self.assertNotIn("autoplay", html)
        self.assertNotIn("base64", html)

    def test_a_library_reached_through_a_link_keeps_its_recordings_and_refuses_links_inside(self):
        with tempfile.TemporaryDirectory() as root:
            real, link = Path(root).resolve() / "real", Path(root).resolve() / "link"
            folder = real / "docs/audio"
            folder.mkdir(parents=True)
            for stem in ("bright", "low", "release-home", "release-long", "private"):
                (folder / (stem + ".wav")).write_bytes(self.samples[0].read_bytes())
            (folder / "release-return.wav").symlink_to(folder / "private.wav")
            link.symlink_to(real, target_is_directory=True)
            for library in (real, link):
                with self.subTest(library=library.name), patch.object(room, "ROOT", library):
                    self.assertEqual([t["src"] for t in Tags(room.page()).audio],
                                     [(folder / name).as_uri() for name in ("bright.wav", "low.wav")])

    def test_reduced_library_omits_incomplete_groups_and_unlisted_files(self):
        with tempfile.TemporaryDirectory() as root:
            folder = Path(root) / "docs/audio"
            folder.mkdir(parents=True)
            for stem in ("release-home", "release-long", "unlisted", "spoken-m1-a", "spoken-m1-b"):
                (folder / (stem + ".wav")).write_bytes(self.samples[0].read_bytes())
            (folder / "release-return.wav").symlink_to(folder / "unlisted.wav")
            with patch.object(room, "ROOT", Path(root)):
                html = room.page()
                self.assertEqual([Path(t["src"]).name for t in Tags(html).audio],
                                 ["spoken-m1-a.wav", "spoken-m1-b.wav"])
                self.assertNotIn("release-home", html)
                self.assertNotIn("unlisted.wav", html)
                self.assertNotIn('href="#practice"', html)
                self.assertEqual(len(Tags(room.page(voices=[self.samples[1]])).audio), 1)

    @unittest.skipUnless(os.environ.get("PS3300_LISTENING_BROWSER"), "opt in to the muted Playwright check")
    def test_browser_auditions_switch_restart_and_stop_from_the_keyboard(self):
        from playwright.sync_api import expect, sync_playwright

        with tempfile.TemporaryDirectory() as root, sync_playwright() as driver:
            html = Path(root) / "library.html"
            html.write_text(room.page(), encoding="utf-8")
            with self.muted_page(driver, html) as page:
                page.set_viewport_size({"width": 320, "height": 640})
                self.assertTrue(page.evaluate("players.every(a => a.paused && a.muted)"))
                self.assertTrue(page.evaluate("document.documentElement.scrollWidth <= innerWidth"))
                buttons = page.locator("button[data-start]")
                for i in (0, 1, 2, 6, 7, 10, 11, 12):
                    buttons.nth(i).press("Enter")
                    page.wait_for_function("i => players[i].currentTime > 0 && !players[i].paused", arg=i)
                    self.assertTrue(page.evaluate("i => players.every((a,j) => j === i || a.paused)", i))
                    expect(page.locator("[data-playing]")).to_have_text(
                        page.locator("audio").nth(i).get_attribute("aria-label"))
                    self.assertEqual(page.locator("button[aria-current=true]").count(), 1)
                self.assertGreaterEqual(page.evaluate("players[12].currentTime"), 18.4)
                page.keyboard.press("Escape")
                self.assertTrue(page.evaluate("players.every(a => a.paused)"))
                self.assertEqual(page.locator("[aria-current]").count(), 0)
                page.evaluate("players[0].currentTime = 3")
                buttons.first.press("Space")
                page.wait_for_function("() => !players[0].paused && players[0].currentTime < 1")
                page.locator("[data-stop]").click()
                self.assertTrue(page.evaluate("players.every(a => a.paused)"))

    @unittest.skipUnless(os.environ.get("PS3300_LISTENING_BROWSER"), "opt in to the muted Playwright check")
    def test_browser_last_native_play_wins_and_escape_stops_it(self):
        from playwright.sync_api import sync_playwright

        with tempfile.TemporaryDirectory() as root, sync_playwright() as driver:
            html = Path(root) / "pair.html"
            html.write_text(room.page(pairs=[self.samples]), encoding="utf-8")
            with self.muted_page(driver, html) as page:
                page.evaluate("for (const a of players.slice(0, 2)) a.play().catch(() => {})")
                page.wait_for_function("() => players.some(a => a.currentTime > 0 && !a.paused)")
                self.assertEqual(page.evaluate("players.slice(0,2).map(a => a.paused)"), [True, False])
                page.keyboard.press("Escape")
                self.assertTrue(page.evaluate("players.every(a => a.paused)"))

    @unittest.skipUnless(os.environ.get("PS3300_LISTENING_BROWSER"), "opt in to the muted Playwright check")
    def test_browser_keyboard_cards_leave_room_for_the_native_player(self):
        from playwright.sync_api import sync_playwright

        with tempfile.TemporaryDirectory() as root, sync_playwright() as driver:
            a, b = self.session(root, "first"), self.session(root, "second")
            html = Path(root) / "keys.html"
            html.write_text(room.page(keys=[("A", a, "B", b)], keys_cues=[(0, 0, 8)]), encoding="utf-8")
            with self.muted_page(driver, html) as page:
                page.set_viewport_size({"width": 320, "height": 640})
                self.assertGreater(page.locator("audio").first.bounding_box()["width"], 245)
                self.assertTrue(page.evaluate("document.documentElement.scrollWidth <= innerWidth"))
                page.locator("[data-part]").first.press("Enter")
                page.wait_for_function("() => !players[0].paused")
                page.keyboard.press("Escape")
                self.assertTrue(page.evaluate("players.every(a => a.paused)"))

    def test_references_and_cues_follow_the_requested_order(self):
        tags = Tags(room.page(pairs=[self.samples, self.samples[::-1]], voices=[self.samples[1]],
                              cues=[(0, 1, 2, 4), (3, 4, 5, 6)]))
        self.assertEqual(len(tags.audio), 10)
        self.assertEqual([float(b["data-start"]) for b in tags.cues[:6]], list(range(6)))
        self.assertEqual([float(b["data-seconds"]) for b in tags.cues[:6]], [4] * 3 + [6] * 3)
        self.assertEqual(tags.audio[3]["src"], self.samples[2].resolve().as_uri())
        self.assertEqual(tags.audio[6]["src"], self.samples[1].resolve().as_uri())
        self.assertEqual(len({a["aria-label"] for a in tags.audio[:6]}), 6)

    def test_bad_input_cannot_make_partial_comparisons(self):
        for cue in [(-1, 2, 3, 4), (0, float("nan"), 2, 4), (0, 0, 0, 0), (0, 1, 2, float("inf"))]:
            with self.subTest(cue=cue), self.assertRaises(ValueError):
                room.page(pairs=[self.samples], cues=[cue])
        for args in [dict(titles=["extra"]), dict(cues=[(0, 1, 2, 3)]), dict(voices=[Path(__file__)])]:
            with self.assertRaises(ValueError):
                room.page(**args)
        with tempfile.TemporaryDirectory() as folder:
            src = Path(folder) / "broken.wav"
            src.write_bytes(b"broken")
            with self.assertRaises(ValueError):
                room.page(voices=[src])

    def test_songbook_keeps_singers_and_techniques_separate_from_returns(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for singer, name in [("female1", "f1"), ("male1", "m1")]:
                for song, version in [("row", "spoken")] + [
                        (song, v) for song in ("row", "dona", "caro") for v in ("straight", "vibrato")]:
                    path = root / singer / "excerpts" / version / f"{name}_{song}_{version}.wav"
                    path.parent.mkdir(exist_ok=True, parents=True)
                    path.write_bytes(b"RIFF\x04\x00\x00\x00WAVE")
                for vowel in "aiu":
                    path = root / singer / "long_tones" / "straight" / f"{name}_long_straight_{vowel}.wav"
                    path.parent.mkdir(exist_ok=True, parents=True)
                    path.write_bytes(b"RIFF\x04\x00\x00\x00WAVE")
            out = root / "songs.html"
            with patch.object(sys, "argv", ["listening_room.py", "--out", str(out), "--vocalset-full",
                                          str(root), "--songs", "--pair", *map(str, self.samples)]):
                room.main()
            html = out.read_text()
            tags = Tags(html)
            self.assertEqual(len(tags.audio), 3 + 14 + 6 + 3)
            self.assertEqual([b["data-seconds"] for b in tags.cues[:14]], ["5"] * 14)
            self.assertEqual(len({b["aria-label"] for b in tags.cues[:14]}), 14)
            self.assertEqual(len([a for a in tags.audio if "Return" in a["aria-label"]]), 2)
            for anchor in ("returns", "f1", "m1", "dona", "caro"):
                self.assertIn(f'href="#{anchor}"', html)
                self.assertEqual(html.count(f'id="{anchor}"'), 1)
            for voice in ("f1", "m1"):
                for song in ("dona", "caro"):
                    for version in ("straight", "vibrato"):
                        filename = f"{voice}_{song}_{version}.wav"
                        self.assertEqual(sum(a["src"].endswith("/" + filename) for a in tags.audio), 1)
            path = root / "male1/excerpts/vibrato/m1_caro_vibrato.wav"
            path.unlink()
            self.assertEqual(len(Tags(room.page(root)).audio), 15)
            with self.assertRaises(FileNotFoundError):
                room.page(root, songs=True)
        with self.assertRaisesRegex(ValueError, "vocalset-full"):
            room.page(songs=True)

    def test_local_titles_and_names_are_plain_text(self):
        with tempfile.TemporaryDirectory() as folder:
            src = Path(folder) / "<unheard> & #1.wav"
            src.write_bytes(b"RIFF\x04\x00\x00\x00WAVE")
            html = room.page(pairs=[self.samples], titles=["<script>alert('title')</script>"], voices=[src])
            self.assertNotIn("<script>alert", html)
            self.assertIn("&lt;script&gt;", html)
            self.assertIn("&lt;unheard&gt; &amp; #1.wav", html)
            self.assertEqual(Tags(html).audio[3]["src"], src.resolve().as_uri())

    def test_cli_preserves_existing_pages_and_writes_only_html(self):
        with tempfile.TemporaryDirectory() as folder, contextlib.redirect_stderr(io.StringIO()):
            out = Path(folder) / "examples.html"
            with patch.object(sys, "argv", ["listening_room.py", "--out", str(out), "--voice", str(self.samples[0])]):
                room.main()
                self.assertEqual(len(Tags(out.read_text()).audio), 4)
                self.assertEqual(list(Path(folder).iterdir()), [out])
                out.write_text("original")
                with self.assertRaises(SystemExit) as failure:
                    room.main()
                self.assertEqual(failure.exception.code, 2)
                self.assertEqual(out.read_text(), "original")


if __name__ == "__main__":
    unittest.main()
