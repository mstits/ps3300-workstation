"""No audio files or devices. Exercise the frozen comparison and port evidence."""
from copy import deepcopy
from dataclasses import replace
from pathlib import Path
import json
import struct
import unittest
from unittest.mock import patch

import right_balance_trial as rb
from speech_trial import Take, probe


class RightTrial(unittest.TestCase):
    def setUp(self):
        self.a = probe("quick-speech")
        self.b = deepcopy(self.a)
        self.b["rules"][8].update(input="voice_hf_balance_db",
                                  map={"kind": "linear", "from": [-6, 18], "to": [.83377860, .93945879]})
        self.takes = [Take(rb.M03, str(i), 20*i, deepcopy(p), 6, "microAUDIO 722", Path(f"{i}.wav"))
                      for i, p in enumerate([self.a, self.b, self.b, self.a], 1)]

    def test_exact_abba_and_fresh_matched_takes(self):
        rb.validate(self.takes)
        serialized = deepcopy(self.takes)
        def end(value):
            return struct.unpack("<f", struct.pack("<f", value))[0]
        for t in serialized:
            t.policy["rules"][8]["smoothing_ms"] = 3.0
            if "to" in t.policy["rules"][8]["map"]:
                t.policy["rules"][8]["map"]["to"] = list(map(end, [.83377860, .93945879]))
        rb.validate(serialized)
        for i, changes in [(0, dict(policy=self.b)), (1, dict(policy=self.a)),
                           (2, dict(sample="1")), (2, dict(start=40)), (3, dict(gain=4)),
                           (3, dict(device="loopback")), (2, dict(file=Path("1.wav")))]:
            trial = self.takes.copy()
            trial[i] = replace(trial[i], **changes)
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                rb.validate(trial)
        with self.assertRaises(ValueError):
            rb.validate([replace(t, source="different") for t in self.takes])
        with self.assertRaises(ValueError):
            rb.validate([replace(t, start=i) for i,t in enumerate(self.takes)])
        with self.assertRaises(ValueError):
            rb.validate([replace(t, device="BlackHole") for t in self.takes])
        for index, key, value in [(8, "max_rate_hz", 60), (8, "map", {"kind":"follow"}),
                                   (7, "max_rate_hz", 60), (10, "hysteresis_steps", 1)]:
            trial = deepcopy(self.takes)
            for t in trial[1:3]:
                t.policy["rules"][index][key] = value
            with self.subTest(key=key, index=index), self.assertRaises(ValueError):
                rb.validate(trial)

    def fixture(self):
        keys = [84, 86, 89, 91, 94]
        starts = [dict(panel="RIGHT", note=k, velocity=44, sample=479, read_us=10000) for k in keys]
        notes = [dict(channel=3, note=k, velocity=44, sent_us=10000, dispatch="accepted",
                      message=i) for i, k in enumerate(keys, 1)]
        trace = dict(start_decisions=starts, sample_rate=48000, dropped_reads=0, dropped_notes=0,
                     dropped_starts=0, reads=[dict(notes=notes, write="accepted", skipped_at_wake=0, skipped_in_work=0)])
        rule = dict(id="p3_hiss_3", input="voice_hf_balance_db",
                    outputs=[dict(output="P3 reso_3", ccs_sent=2, last_cc=115)])
        restore = dict(when="as the run stopped", kept=[], pots_kept=[],
                       notes_released=[dict(panel=3, note=k) for k in keys],
                       put_back=[dict(field="panel_3.reso_3", left_at_cc=115, put_back_cc=89)])
        run = dict(note_trace=trace, notes=dict(started=5, most_left_out_by_the_cap=0, sounding=5),
                   input_trim_db=0., character=None, echo=None, push=None, key_voice=None,
                   rules=[rule], restored=restore, key_presses=0, updates=0,
                   replay=dict(sample_rate=48000), skipped_reads=0, late_ticks=0, stopped=None,
                   ticks=1100, read_timing=dict(reads=1100, skip_events=0, skipped_during_work=0, replay_coverage=dict(
                       level={}, spectrum={})))
        rows = [(10, "note_on", f"92 {k:02X} 2C") for k in keys]
        rows.extend([(100, "cc", "B2 35 6A"), (110, "cc", "B0 18 0A"), (4200, "cc", "B2 35 73")])
        rows.extend((11000, "note_off", f"82 {k:02X} 00") for k in keys)
        rows.append((11001, "cc", "B2 35 59"))
        log = dict(format="ps3300 send log 2", demo=False, multi_channel=True, global_channel=1,
                   messages_lost=dict(entries=0, exact=True), refused={}, no_port={},
                   window=dict(from_ms=0, to_ms=12000),
                   message_columns=["number", "at_ms", "kind", "bytes", "outcome"],
                   messages=[[i, t, kind, raw, "accepted"] for i, (t, kind, raw) in enumerate(rows, 1)])
        return run, log

    def test_needs_clean_completed_run_and_real_right_receipts_including_restore(self):
        run, log = self.fixture()
        rb.controls(run, log, self.b)
        for obj, key, wrong in [
            (run, "stopped", "cancelled"), (run, "key_presses", 1), (run, "updates", 1),
            (run, "character", "voice"), (run, "push", True),
            (run, "late_ticks", 1), (run, "skipped_reads", 1), (run, "read_timing", {}),
            (run["read_timing"], "skip_events", 1), (run["note_trace"], "dropped_reads", 1),
            (run["read_timing"], "reads", 1099), (run["note_trace"]["reads"][0], "write", "refused"),
            (run["restored"], "kept", ["cc"]), (run["restored"], "notes_released", []),
            (run["rules"][0], "input", "voice_hf_centroid_hz"),
            (run["rules"][0]["outputs"][0], "ccs_sent", 1),
            (log, "demo", True), (log, "global_channel", 2),
        ]:
            with self.subTest(key=key), patch.dict(obj, {key: wrong}), self.assertRaises(ValueError):
                rb.controls(run, log, self.b)
        for index, raw in [(5, "B1 35 6A"), (6, "B0 18 00"), (7, "B2 35 71"),
                           (9, "82 54 00"), (-1, "B2 35 58")]:
            bad = deepcopy(log)
            bad["messages"][index][3] = raw
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                rb.controls(run, bad, self.b)
        for kind, raw in [("program", "C0 42"), ("pitch", "E0 00 00"), ("sysex", None), ("cc", "B2 7B 00")]:
            bad = deepcopy(log)
            bad["messages"].insert(7, [0, 9970, kind, raw, "accepted"])
            bad["messages"].sort(key=lambda r: r[1])
            for i, row in enumerate(bad["messages"], 1):
                row[0] = i
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                rb.controls(run, bad, self.b)

    def test_trial_refuses_interruption_before_reading_audio(self):
        files = [dict(input="replayed voice"), dict(input="synth", input_health=dict(
            same_stream=True, dropped_frames=0, stream_errors=0, dropped_callbacks=1))]
        replay = dict(saved=dict(files=files), factory=self.a["name"], keys_speak=False, hold_keys=[], file="M03.wav")
        run = dict(policy=self.a["name"], stopped=None, speaker_saver_warnings=0, replay=replay)
        job = dict(state="done", tool="run_policy", result=dict(is_error=False, content=run))
        for state, reason in [("done", "Interrupted synth input"), ("cancelled", "interrupted replay")]:
            report = dict(input=dict(file="M03.wav", policy=self.a), job=dict(job, state=state))
            with patch("word_check.load", return_value=json.dumps(report)), self.assertRaisesRegex(ValueError, reason):
                rb.compare(Path("."), [Path("r")] * 4, [Path("log")] * 4)

    def test_pairs_cannot_hide_a_carried_key_or_different_mixer_or_input(self):
        def paired(edit=None, asked="M03.wav"):
            runs = [self.fixture() for _ in self.takes]
            def report(i):
                return json.dumps(dict(input=dict(file=asked if i == 2 else "M03.wav"),
                                       job=dict(result=dict(content=runs[i][0]))))
            for i, (run, log) in enumerate(runs):
                track = dict(input="synth", sample_rate=192000, channel=1, input_health={})
                run["replay"].update(file="M03.wav", saved=dict(files=[track]))
                if i in (0, 3):
                    run["rules"][0].update(input="voice_hf_centroid_hz")
                    run["rules"][0]["outputs"][0]["last_cc"] = 108
                    run["restored"]["put_back"][0]["left_at_cc"] = 108
                    log["messages"][5][3] = "B2 35 6B"
                    log["messages"][7][3] = "B2 35 6C"
            if edit:
                edit(*runs[2])
            with patch.object(rb, "take", side_effect=self.takes), patch.object(rb, "wire_evidence", side_effect=runs), \
                    patch.object(rb, "load", side_effect=report), \
                    patch.object(rb, "samples", return_value=None), patch.object(rb, "contrasts", return_value=[{}]*3):
                return rb.compare(Path("."), range(4), range(4))
        self.assertEqual(len(paired()["contrast"]), 3)
        with self.assertRaisesRegex(ValueError, "Source or input format changed"):
            paired(asked="another day/M03.wav")
        for edit in [lambda r, l: r["replay"]["saved"]["files"][0].pop("input_health"),
                     lambda r, l: r.update(input_trim_db=6.),
                     lambda r, l: r["replay"]["saved"]["files"][0].pop("channel"),
                     lambda r, l: r["replay"]["saved"]["files"][0].update(channel=2),
                     lambda r, l: r["replay"]["saved"]["files"][0].update(channel=True),
                     lambda r, l: r["replay"]["saved"]["files"][0].update(sample_rate=48000),
                     lambda r, l: l["messages"][6].__setitem__(3, "B0 18 0B"),
                     lambda r, l: r["replay"].update(file="other.wav")]:
            with self.assertRaises(ValueError):
                paired(edit)
        events = [(5, 0xb0, 24, 10), (6, 0xb2, 53, 109)]
        _, first = rb.state(events, 100, 200)
        for at, status, key in [(90, 0x90, 60), (135, 0xb2, 52), (90, 0xb1, 53)]:
            _, other = rb.state(events + [(at, status, key, 80)], 100, 200)
            self.assertNotEqual(first, other)
        with self.assertRaises(ValueError):
            rb.state([(5, 0xb0, 24, 0), events[1], (201, 0xb0, 24, 10)], 100, 200)
        def silent_difference(value):
            return rb.state([(5, 0xb0, 24, 0), (6, 0xb2, 53, value),
                             (101, 0xb2, 53, 115), (125, 0xb0, 24, 9)], 100, 200)
        self.assertEqual(silent_difference(109), silent_difference(114))

    def test_a_ratio_above_numerical_zero_is_not_evidence_of_an_opening(self):
        import numpy as np
        x = np.full(11*24000, 1e-8)
        with self.assertRaises(ValueError):
            rb.contrasts(x, [x]*4)
        for band in (0, 1):
            def near_floor(_, span, lag):
                levels = [1e-6, 1e-6]
                levels[band] = 2e-8 if span == (10500, 10900) else 3e-8
                return levels
            with patch.object(rb, "powers", side_effect=near_floor), self.assertRaises(ValueError):
                rb.contrasts(x, [x]*4)

    def test_fixed_delays_do_not_reward_a_different_lag_or_inverted_contrast(self):
        def measured(data, span, delay):
            self.assertIn(span, [(3675, 3810), (7955, 8020), (8620, 8670)])
            return {3675:1, 7955:11, 8620:7}[span[0]] * data + delay/10
        def levels(_, span, _lag):
            return [1e-9]*2 if span == (10500, 10900) else [1e-6]*2
        with patch.object(rb, "balance_db", side_effect=measured), patch.object(rb, "powers", side_effect=levels):
            result = rb.contrasts(1, [0, .4, -1, .2])
        self.assertEqual([r["lag_ms"] for r in result], [25, 40, 55])
        for row in result:
            self.assertEqual(row["source_db"], [10, 6])
            self.assertAlmostEqual(row["error_reduction_db"][0][0], 4)
            self.assertAlmostEqual(row["error_reduction_db"][1][1], -7.2)
        with patch.object(rb, "balance_db", return_value=None), self.assertRaises(ValueError):
            rb.contrasts(1, [0, .4, -1, .2])


if __name__ == "__main__":
    unittest.main()
