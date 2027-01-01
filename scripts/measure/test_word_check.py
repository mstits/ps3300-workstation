"""Synthetic fixtures. Never run a device or a browser for the unit tests."""
import base64
import json
from pathlib import Path
import re
import tempfile
import unittest
from unittest.mock import patch

import numpy as np
from scipy.io import wavfile

import word_check as wc


class WordCheckTests(unittest.TestCase):
    def test_live_device_fault_or_change_cannot_reach_a_blind_page(self):
        report = self.pairs[0][0]
        data = json.loads(report.read_text())
        run = data["job"]["result"]["content"]
        run["skipped_reads"] = 0
        track = run["replay"]["saved"]["files"][0]
        ok = dict(same_stream=True, stream_errors=0, dropped_callbacks=0, dropped_frames=0)
        root = self.root.resolve(strict=True)
        track["input_health"] = ok
        report.write_text(json.dumps(data))
        wc.capture(root, report)
        for fault in (dict(same_stream=False), dict(stream_errors=1), dict(dropped_callbacks=1),
                      dict(dropped_frames=720), dict(stream_errors=False), dict(dropped_frames=None)):
            track["input_health"] = ok | fault
            report.write_text(json.dumps(data))
            with self.assertRaisesRegex(ValueError, "synth input"):
                wc.prepare(root, self.pairs, self.out)
            self.assertFalse(self.out.exists())
        track["input_health"] = ok | dict(stream_errors=1)
        track["warning"] = "Synth input reported a stream error"
        report.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "synth input"):
            wc.capture(root, report)
        wc.capture(root, report, diagnostic_only=True)
        track["input_health"] = dict(same_stream=False)
        report.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "synth input"):
            wc.capture(root, report, diagnostic_only=True)

    def test_stalled_reader_cannot_reach_blind_copy_even_if_finished_wav_is_complete(self):
        report = self.pairs[0][0]
        data = json.loads(report.read_text())
        run = data["job"]["result"]["content"]
        run["skipped_reads"] = 0
        row = dict(sample_rate=wc.RATE, source_samples=wc.RATE, source_windows=100,
                   covered_samples=wc.RATE, uncovered_samples=0, repeated_windows=1, unavailable_windows=0)
        run["read_timing"] = dict(replay_coverage=row)
        report.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "Repeated or unavailable"):
            wc.prepare(self.root, self.pairs, self.out)
        self.assertFalse(self.out.exists())
        root = self.root.resolve(strict=True)
        wc.capture(root, report, diagnostic_only=True)
        row["repeated_windows"] = 0
        run["skipped_reads"] = 1
        report.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "skipped"):
            wc.capture(root, report)
        run["skipped_reads"] = 0
        report.write_text(json.dumps(data))
        wc.capture(root, report)
        row["level"] = dict(window_samples=960, uncovered_samples=0)
        row["spectrum"] = dict(window_samples=1024, uncovered_samples=1, first_uncovered_sample=1100)
        report.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "spectrum"):
            wc.prepare(root, self.pairs, self.out)
        self.assertFalse(self.out.exists())
        wc.capture(root, report, diagnostic_only=True)
        row.pop("spectrum")
        report.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "spectrum"):
            wc.capture(root, report)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.out = self.root / "check"
        self.pairs = []
        self.expected = {}
        t = np.arange(wc.RATE) / wc.RATE
        (self.root / "voices").mkdir()
        for i in range(3):
            source = (.1 * np.sin(2 * np.pi * t * (110 + 50*i))).astype("f4")
            voice = self.root / f"voices/never-show-{i}.wav"
            wavfile.write(voice, wc.RATE, source)
            pair = []
            for j, label in enumerate(["Secret one", "Secret two"]):
                tag = f"private-{i}-{j}"
                mic = self.root / (tag + "_mic.wav")
                synth = self.root / (tag + "_synth.wav")
                pad = wc.DELAY * 2
                wavfile.write(mic, wc.RATE, np.pad(source, (0, pad)))
                direct = np.zeros(len(t) + pad, dtype="f4")
                direct[wc.DELAY + 5+i+j*3] = -.125
                direct[wc.DELAY + 17] = .0625
                direct[0] = .25  # outside the aligned window
                wavfile.write(synth, wc.RATE, direct)
                self.expected[i, j] = np.rint(65534 * direct[wc.DELAY:wc.DELAY+len(t)]).astype("<i2")
                saved = dict(files=[dict(input="synth", saved_wav=str(synth), sample_rate=wc.RATE, live=True),
                                    dict(input="replayed voice", saved_wav=str(mic), sample_rate=wc.RATE)])
                replay = dict(file=voice.name, sample_rate=wc.RATE, seconds=1, sensitivity_db=6,
                              hold_keys=[], keys_speak=False, factory=label, saved=saved)
                run = dict(policy=label, replay=replay, stopped=None, speaker_saver_warnings=0)
                request = dict(file=str(voice), policy=dict(name=label), save_wav=tag + ".wav")
                obj = dict(input=request, job=dict(state="done", tool="run_policy", result=dict(content=run, is_error=False)))
                report = self.root / (tag + ".json")
                report.write_text(json.dumps(obj), encoding="utf-8")
                pair.append(report)
            self.pairs.append(pair)

    def prepare(self):
        wc.prepare(self.root, self.pairs, self.out)
        key = json.loads(wc.load(self.out/"private/key.json"))
        html = wc.load(self.out/"listen.html")
        payload = json.loads(re.search(r'<script id="session" type="application/json">(.*?)</script>', html)[1])
        return html, key, payload

    def change(self, edit):
        report = self.pairs[0][0]
        data = json.loads(wc.load(report))
        edit(data, data["job"]["result"]["content"]["replay"]["saved"]["files"])
        report.write_text(json.dumps(data), encoding="utf-8")

    def rejects(self, why):
        with self.assertRaisesRegex(ValueError, why):
            self.prepare()
        self.assertFalse(self.out.exists())

    def test_hidden_identity_aligned_audio_and_balanced_alternates(self):
        html, key, payload = self.prepare()
        for forbidden in ["Secret one", "Secret two", "never-show-", "private-0", str(self.root)]:
            self.assertNotIn(forbidden, html)
        self.assertEqual(payload["session"], key["session"])
        self.assertEqual(set(payload), {"session", "clips"})
        self.assertEqual(len(payload["clips"]), 6)
        first, second = key["trials"][:3], key["trials"][3:]
        self.assertEqual(sorted(t["phrase"] for t in first), [0, 1, 2])
        self.assertIn(sum(t["condition"] for t in first), [1, 2])
        self.assertEqual(len({t["id"] for t in key["trials"]}), 6)
        for a, b in zip(first, second):
            self.assertEqual(a["phrase"], b["phrase"])
            self.assertNotEqual(a["condition"], b["condition"])
        for item, clip in zip(key["trials"], payload["clips"]):
            self.assertEqual(set(clip), {"id", "pcm"})
            self.assertEqual(clip["id"], item["id"])
            actual = np.frombuffer(base64.b64decode(clip["pcm"]), dtype="<i2")
            np.testing.assert_array_equal(actual, self.expected[item["phrase"], item["condition"]])
        for name in ("listen.html", "private/key.json"):
            self.assertEqual((self.out/name).stat().st_mode & 0o077, 0)
        with self.assertRaises(FileExistsError):
            self.prepare()

    def test_cancelled_job(self):
        self.change(lambda r, _: r["job"].update(state="cancelled"))
        self.rejects("interrupted")

    def test_panel_locks_phrases_before_exposure_and_never_embeds_a_second_take(self):
        phrases = [f"secret phrase {i}" for i in range(8)]
        audio = [(np.arange(1, i+101, dtype="<i2"), np.full(100+i, 300, dtype="<i2")) for i in range(8)]
        with patch.object(wc, "paired_returns", return_value=(["A", "B"], audio)):
            with self.assertRaisesRegex(ValueError, "different"):
                wc.panel(self.root, [None]*8, self.out, [phrases[0]]*8)
            self.assertFalse(self.out.exists())
            wc.panel(self.root, [None]*8, self.out, phrases)
        panel = json.loads(wc.load(self.out/"private/panel.json"))
        answers = []
        for index, key in enumerate(panel["keys"], 1):
            page = wc.load(self.out/f"listen-{index}.html")
            self.assertNotIn("secret phrase", page)
            data = json.loads(re.search(r'<script id="session" type="application/json">(.*?)</script>', page)[1])
            self.assertTrue(data["firstOnly"])
            self.assertEqual(len(data["clips"]), 8)
            self.assertEqual(data["session"], key["session"])
            self.assertEqual(sum(t["condition"] for t in key["trials"][:8]), 4)
            rows = []
            for t, clip in zip(key["trials"], data["clips"]):
                self.assertEqual(t["id"], clip["id"])
                pcm = np.frombuffer(base64.b64decode(clip["pcm"]), dtype="<i2")
                self.assertLessEqual(abs(pcm).max(), 8192)
                self.assertAlmostEqual(float(np.mean(pcm.astype(float)**2)**.5), panel["rms_pcm"], delta=1.)
                words = phrases[t["phrase"]] if t["condition"] else ""
                rows.append(dict(id=t["id"], words=words, familiar=False, interrupted=False))
            answers.append(dict(session=data["session"], answers=rows))
        result = wc.panel_result(panel, answers[::-1])
        self.assertEqual(result["accuracy_percent"], [0., 100.])
        self.assertEqual(result["assignments"], 4900)
        self.assertAlmostEqual(result["one_sided_p"], 1/4900)
        self.assertEqual(result["verdict"], "word gain")
        self.assertNotIn("secret phrase", json.dumps(result))
        with self.assertRaises(ValueError):
            wc.panel_result(panel, answers[:3] + answers[:1])
        answers[1]["answers"][0]["interrupted"] = True
        self.assertEqual(wc.panel_result(panel, answers)["verdict"], "incomplete")
        answers[1]["answers"][0]["interrupted"] = False
        for pack in answers:
            for row in pack["answers"]:
                row["words"] = ""
        tied = wc.panel_result(panel, answers)
        self.assertEqual(tied["verdict"], "inconclusive")
        self.assertEqual(tied["one_sided_p"], 1.)
        panel["keys"][1] = panel["keys"][0]
        with self.assertRaises(ValueError):
            wc.panel_result(panel, answers)

    def test_ended_early_even_when_job_returned_a_report(self):
        self.change(lambda r, _: r["job"]["result"]["content"].update(stopped="panic"))
        self.rejects("interrupted")

    def test_relative_input_is_resolved_in_the_selected_recordings_folder(self):
        self.change(lambda r, _: r["input"].update(file="voices/never-show-0.wav"))
        self.prepare()

    def test_the_request_says_where_the_replayed_file_lies(self):
        def report(asked, read):
            return dict(input=dict(file=asked), job=dict(result=dict(content=dict(replay=dict(file=read)))))
        root = Path("/recordings")
        # The replay names the file only. An older report holds its whole path.
        for asked, read in [("old/voice.wav", "voice.wav"), ("old/voice.wav", "/recordings/old/voice.wav"),
                            ("/recordings/old/voice.wav", "voice.wav")]:
            with self.subTest(asked=asked, read=read):
                self.assertEqual(wc.source_file(root, report(asked, read)), root / "old/voice.wav")
        for asked, read in [("old/voice.wav", "other.wav"), ("old/voice.wav", "/recordings/new/voice.wav")]:
            with self.subTest(asked=asked, read=read), self.assertRaisesRegex(ValueError, "another file"):
                wc.source_file(root, report(asked, read))

    def test_same_stem_in_another_folder_has_no_claim_on_the_return(self):
        self.change(lambda r, _: r["input"].update(save_wav="other/private-0-0.wav"))
        self.rejects("original live synth")

    def test_report_does_not_allow_files_outside_the_recordings_root(self):
        with tempfile.TemporaryDirectory() as d:
            def move(r, files):
                path = Path(files[0]["saved_wav"])
                away = path.rename(Path(d)/path.name)
                files[0]["saved_wav"] = str(away)
                r["input"]["save_wav"] = str(Path(d)/"private-0-0.wav")
                mic = Path(files[1]["saved_wav"])
                files[1]["saved_wav"] = str(mic.rename(Path(d)/mic.name))
            self.change(move)
            self.rejects("selected recordings")

    def test_a_symlink_cannot_turn_a_different_microphone_into_a_return(self):
        synth = self.root/"private-0-0_synth.wav"
        unrelated = self.root/"private-1-0_mic.wav"
        synth.unlink()
        synth.symlink_to(unrelated)
        self.rejects("original live synth")

    def test_muted_and_clipped_returns_never_normalized(self):
        path = self.root/"private-0-0_synth.wav"
        rate, samples = wavfile.read(path)
        for peak in (0., 1.):
            wavfile.write(path, rate, np.full_like(samples, peak))
            self.rejects("unclipped")

    def test_refuse_vocoder_even_with_only_two_files(self):
        self.change(lambda r, _: r["input"]["policy"].update(vocoder=True))
        self.rejects("custom policy")

    def test_offline_synth_and_wrong_rate(self):
        self.change(lambda _, f: f[0].update(live=False))
        self.rejects("original live synth")
        self.change(lambda _, f: f[0].update(live=True, sample_rate=44100))
        self.rejects("declared rates")

    def test_partial_capture_warning(self):
        self.change(lambda _, f: f[0].update(warning="route changed"))
        self.rejects("clean saved")

    def test_never_accept_an_extra_words_track(self):
        self.change(lambda _, f: f.append(dict(input="words")))
        self.rejects("two clean")

    def test_only_original_live_synth_file(self):
        self.change(lambda _, f: f[0].update(saved_wav=f[1]["saved_wav"]))
        self.rejects("original live synth")

    def test_delayed_rescaled_dry_copy_in_synth_file(self):
        def overwrite(_, files):
            rate, dry = wavfile.read(files[1]["saved_wav"])
            wavfile.write(files[0]["saved_wav"], rate, -.3 * np.roll(dry, 1800))
        self.change(overwrite)
        self.rejects("controller copy")

    def test_audio_outside_the_selected_window_does_not_mask_a_dry_copy(self):
        def overwrite(_, files):
            rate, dry = wavfile.read(files[1]["saved_wav"])
            x = np.roll(dry, wc.DELAY)
            x[:wc.DELAY] = .7
            wavfile.write(files[0]["saved_wav"], rate, x)
        self.change(overwrite)
        self.rejects("controller copy")

    def test_controller_must_match_the_source_including_tail(self):
        def replace(_, files):
            rate, dry = wavfile.read(files[1]["saved_wav"])
            dry[-1] = .1
            wavfile.write(files[1]["saved_wav"], rate, dry)
        self.change(replace)
        self.rejects("source and silence")

    def test_same_phrase_twice(self):
        self.pairs[1] = self.pairs[0]
        self.rejects("Repeated source")

    def test_mismatched_phrase_pair(self):
        self.pairs[1][0] = self.pairs[2][0]
        self.rejects("same source")

    def test_changed_policy(self):
        self.change(lambda r, _: r["input"]["policy"].update(level=10))
        self.rejects("same policies")

    def test_identical_conditions_are_not_a_comparison(self):
        first, other = [self.root/f"private-0-{n}_synth.wav" for n in (0, 1)]
        other.write_bytes(first.read_bytes())
        self.rejects("same return")

    def test_condition_cannot_reuse_another_phrases_recording(self):
        first, other = [self.root/f"private-{n}-0_synth.wav" for n in (0, 1)]
        other.write_bytes(first.read_bytes())
        self.rejects("reused return")

    def test_listener_scores_keep_exposure_and_interruptions_separate(self):
        _, key, _ = self.prepare()
        phrases = ["I've got this", "Two coins", "Green"]
        answers = [dict(id=t["id"], familiar=False, interrupted=False, words=phrases[t["phrase"]].replace("'", "’").upper()+"!")
                   for t in key["trials"]]
        answers[1].update(words="", familiar=True)
        answers[2].update(interrupted=True)
        answers[3].update(words="")
        pack = dict(session=key["session"], answers=answers)
        scored = wc.score(key, pack, phrases)
        self.assertEqual([s["group"] for s in scored], ["first", "familiar", "interrupted", "repeat", "familiar", "repeat"])
        self.assertEqual(scored[0]["word_edits"], 0)
        self.assertEqual(scored[3]["word_edits"], scored[0]["reference_words"])
        self.assertEqual([r["round"] for r in scored], [1, 1, 1, 2, 2, 2])
        self.assertEqual(wc.score(key, dict(pack, answers=answers[:3]), phrases), scored[:3])
        for bad in (dict(pack, session="another check"), dict(pack, answers=answers[:-1]),
                    dict(pack, answers=answers[::-1]), dict(pack, answers=[dict(a, familiar=0) for a in answers])):
            with self.assertRaises(ValueError):
                wc.score(key, bad, phrases)

    def test_first_pass_export_still_requires_a_complete_key(self):
        _, key, _ = self.prepare()
        answers = [dict(id=t["id"], words="one", interrupted=False, familiar=False) for t in key["trials"][:3]]
        for field, value in (("phrase", -1), ("condition", 2), ("id", answers[0]["id"])):
            trials = [*key["trials"][:-1], dict(key["trials"][-1], **{field: value})]
            with self.subTest(field=field), self.assertRaises(ValueError):
                wc.score(dict(key, trials=trials), dict(session=key["session"], answers=answers), ["one", "two", "three"])

    def test_same_reference_text_twice_is_not_two_unfamiliar_phrases(self):
        _, key, _ = self.prepare()
        answers = [dict(id=t["id"], words="", interrupted=False, familiar=False) for t in key["trials"]]
        with self.assertRaisesRegex(ValueError, "different phrases"):
            wc.score(key, dict(session=key["session"], answers=answers), ["One?", "one", "three"])

    def test_save_only_scores_to_a_fresh_private_file(self):
        _, key, _ = self.prepare()
        rows = [dict(id=t["id"], words="listener guess", interrupted=False, familiar=False) for t in key["trials"]]
        answers = self.root/"answers.json"
        phrases = self.root/"phrases.json"
        results = self.root/"scores.json"
        answers.write_text(json.dumps(dict(session=key["session"], answers=rows)))
        phrases.write_text(json.dumps(["first phrase", "next phrase", "last phrase"]))
        options = ["word_check.py", "score", "--key", str(self.out/"private/key.json"), "--answers",
                   str(answers), "--phrases", str(phrases), "--out", str(results)]
        with patch("sys.argv", options), patch("sys.stderr"):
            wc.main()
            before = results.read_bytes()
            self.assertEqual(len(json.loads(before)), 6)
            self.assertNotIn(b"guess", before)
            self.assertNotIn(b"first phrase", before)
            self.assertEqual(results.stat().st_mode & 0o077, 0)
            with self.assertRaises(SystemExit):
                wc.main()
            self.assertEqual(results.read_bytes(), before)
