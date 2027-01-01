"""Offline tests for the "Thirty-Six Strings" score and runner. No synth and no workstation: the
runner talks to a stub that records every call, or, for the session tests, to a fake MCP endpoint
on an ephemeral loopback port that drops idle sessions the way the server does.

    python3 -I scripts/showcase/test_thirty_six_strings.py
"""
import io
import json
import os
import socketserver
import struct
import sys
import threading
import unittest
import unittest.mock
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import thirty_six_strings as runner  # noqa: E402
import thirty_six_strings_score as score  # noqa: E402


def read_notes(data):
    """(track index, start_s, end_s, key) for every note of a format 1 file at 60 BPM, by a
    reader written for this test: running status is not used by the score, so none is handled."""
    fmt, ntrks, ppq = struct.unpack(">HHH", data[8:14])
    assert data[:4] == b"MThd" and fmt == 1
    pos, notes = 14, []
    for t in range(ntrks):
        assert data[pos:pos + 4] == b"MTrk"
        length = struct.unpack(">I", data[pos + 4:pos + 8])[0]
        body, pos = data[pos + 8:pos + 8 + length], pos + 8 + length
        i, tick, on = 0, 0, {}
        while i < len(body):
            v = 0
            while True:
                b = body[i]
                i += 1
                v = (v << 7) | (b & 0x7F)
                if b < 0x80:
                    break
            tick += v
            status = body[i]
            if status == 0xFF:
                n = body[i + 2]
                i += 3 + n
            elif status & 0xF0 in (0x80, 0x90):
                key, vel = body[i + 1], body[i + 2]
                i += 3
                if status & 0xF0 == 0x90 and vel > 0:
                    on[key] = tick
                else:
                    notes.append((t, on.pop(key) / ppq, tick / ppq, key))
            else:
                raise AssertionError(f"unexpected status {status:#x}")
        assert not on, f"track {t} leaves notes held"
    return ntrks, notes


class Score(unittest.TestCase):
    def test_the_committed_file_is_what_the_script_builds(self):
        with open(score.DEFAULT_SMF, "rb") as f:
            self.assertEqual(f.read(), score.build_smf(), "rebuild with thirty_six_strings_score.py and commit the file")

    def test_each_track_stays_in_its_movement_and_on_the_keyboard(self):
        ntrks, notes = read_notes(score.build_smf())
        self.assertEqual(ntrks, 4)
        for track, movement in [(score.TRACK_GLIDE, "I"), (score.TRACK_PROGRESSION, "II"), (score.TRACK_MELODY, "III")]:
            start, end = score.MOVEMENTS[movement]["window"]
            mine = [n for n in notes if n[0] == track]
            self.assertTrue(mine, f"track {track} has notes")
            self.assertTrue(all(start <= s and e <= end for _, s, e, _ in mine), f"track {track} inside {start} to {end}")
            self.assertTrue(all(48 <= k <= 96 for *_, k in mine), "C3 to C7, the keyboard's range")
        self.assertAlmostEqual(sum(n[2] - n[1] for n in notes if n[0] == score.TRACK_GLIDE) / len(score.GLIDE_KEYS), 146.0)

    def test_progression_chords_never_overlap_so_each_finds_a_silent_panel(self):
        chords = score.progression_chords()
        self.assertEqual(len(chords), 60)
        for (s1, h1, _), (s2, _, _) in zip(chords, chords[1:]):
            self.assertGreater(s2, s1 + h1, "a gap before every chord")

    def test_the_melody_stays_an_octave_over_the_pair(self):
        lowest = min(k for *_, k in score.melody_notes())
        self.assertGreaterEqual(lowest, score.DRONE_TRIM["key"] + 12)
        self.assertEqual(score.melody_notes()[-1][2], 72, "it ends on C5")

    def test_the_7_limit_table(self):
        c = score.ji7_cents()
        self.assertAlmostEqual(c[4], -13.686, places=3)   # 5/4
        self.assertAlmostEqual(c[10], -31.174, places=3)  # 7/4
        self.assertAlmostEqual(c[6], -17.488, places=3)   # 7/5


class Stub:
    """Records every call and answers like the server's dry runs."""

    def __init__(self, fail_on=None, placements=None):
        self.calls = []
        self.fail_on = fail_on
        self.pings = 0
        self.placements = placements

    def keep_alive(self):
        self.pings += 1

    def fresh(self):
        return self

    def close(self):
        pass

    def call(self, tool, args):
        self.calls.append((tool, dict(args)))
        if tool == self.fail_on:
            raise runner.ToolError(f"{tool}: refused by the stub")
        if tool == "get_synth_status_and_patch":
            return {"connection": {"state": "connected"}, "midi_mode": "multi_channel"}
        if tool == "set_microtuning":
            return {"cc_count": 12, "panels": [{"panel": p, "calibration": {"applied": True}} for p in (1, 2, 3)]}
        if tool == "play_midi_file":
            plan = {"notes": 10, "duration_s": 1.0, "notes_per_panel": {}}
            if args.get("tuning"):
                plan["tuning"] = {"chords": 60, "retunes": 60, "compromises": 0, "pot_resolution": "fine"}
                if self.placements is not None:
                    plan["tuning"]["placements"] = self.placements
            return {"plan": plan}
        if tool == "hold_beating_drone":
            if args.get("dry_run"):
                return {"target": {"detune_cents": 6.6}, "coincidence": {"reference_partial": 2}, "fits_governor": True}
            return {"job_id": "job-1"}
        if tool == "get_job":
            return {"state": "done", "result": {"content": {"hold": {"fraction_within_1_bpm_settled": 1.0, "longest_run_within_1_bpm_s": 290.0}}}}
        return {}


class Clock:
    """A clock that sleep moves, so a 15 minute piece runs at once."""

    def __init__(self):
        self.t = 0.0

    def __call__(self):
        return self.t

    def sleep(self, s):
        self.t += s


class DryRun(unittest.TestCase):
    def plan(self):
        return runner.steps("/tmp/score.mid", "test_session")

    def test_dry_run_calls_only_dry_run_variants(self):
        stub, out = Stub(), io.StringIO()
        runner.dry_run(stub, self.plan(), out=out)
        self.assertTrue(stub.calls)
        for tool, args in stub.calls:
            self.assertIs(args.get("dry_run"), True, f"{tool} was called without dry_run")
        tools = {t for t, _ in stub.calls}
        self.assertEqual(tools, {"set_microtuning", "play_midi_file", "hold_beating_drone"})
        self.assertNotIn("record_session", tools, "record_session has no dry run, so a dry run never starts one")
        text = out.getvalue()
        self.assertIn("not called", text)
        self.assertIn("Tolerances", text)
        self.assertIn("0 compromises", text)

    def test_the_plan_glides_rotates_then_pulses_with_the_melody_beside_the_pair(self):
        stub = Stub()
        runner.dry_run(stub, self.plan(), out=io.StringIO())
        tunings = [a for t, a in stub.calls if t == "set_microtuning"]
        self.assertEqual(len(tunings), runner.GLIDE_STEPS + 2)
        self.assertEqual(tunings[0]["custom_cents"], [0.0] * 12, "the glide starts at 12-TET")
        self.assertEqual(tunings[-1]["custom_cents"], [round(c, 3) for c in score.ji7_cents()], "and ends in 7-limit JI")
        self.assertTrue(all(a["use_calibration"] and a["apply_pot_law"] for a in tunings))
        files = [a for t, a in stub.calls if t == "play_midi_file"]
        self.assertEqual([(a["start_s"], a["end_s"]) for a in files], [(0.0, 150.0), (150.0, 570.0), (660.0, 900.0)])
        self.assertEqual((files[1]["tuning"], files[1]["ji_limit"]), ("adaptive_ji", 7))
        self.assertNotIn("groups", files[1], "the rotation has all three panels")
        self.assertEqual(files[2]["groups"], {"panel_1": [score.TRACK_MELODY]}, "the melody only on LEFT")
        (drone,) = [a for t, a in stub.calls if t == "hold_beating_drone"]
        self.assertEqual({n["panel"] for n in drone["notes"]}, {2, 3}, "the pair leaves LEFT free")
        self.assertEqual((drone["trim_panel"], drone["against_panel"], drone["tempo_bpm"]), (2, 3, 60.0))
        self.assertLessEqual(score.DRONE_START_S + drone["minutes"] * 60, score.PIECE_S)

    def test_the_dry_run_and_the_tolerances_name_the_10_bit_paths(self):
        # play_midi_file adaptive_ji sends each retune as a 10-bit pot dump by default
        # (pot_resolution fine). FINE's low bits were measured under the 2026-12-10 beat lock, and
        # the pots' in that day's rerun: notes fit the 10-bit pots at 0.233 cents RMS
        # (reference/measured-response.md).
        out = io.StringIO()
        runner.dry_run(Stub(), self.plan(), out=out)
        self.assertIn("pot_resolution fine", out.getvalue())
        rows = {what: (figure, source) for what, figure, source in runner.tolerances()}
        self.assertNotIn("not measured", rows["FINE at 10 bits"][1])
        pots = [what for what in rows if what.startswith("movement II retunes")]
        self.assertEqual(len(pots), 1, list(rows))
        self.assertIn("pot_resolution fine", rows[pots[0]][0])
        self.assertNotIn("not measured", rows[pots[0]][1])
        self.assertIn("0.233 cents RMS", rows[pots[0]][1])

    def test_the_pot_law_row_reads_the_pots_movement_ii_sends(self):
        # Two placements from the 2026-12-10 dry run: G7 rooted on G on RIGHT sends F at 7/4,
        # -33.4, below the narrow sweep's last reading (394, about -25 cents); the next chord on
        # RIGHT moves no pot and its F still sounds there. A chord on CENTER sends nothing below it.
        # JI on C alone (the row before this test) named Bb only. The row reads whichever table is
        # given, so the narrow sweep is pinned here from its fixture copy.
        narrow = os.path.join(os.path.dirname(os.path.dirname(HERE)), "crates", "ps3300-core",
                              "tests", "fixtures", "pot_law_narrow_2026-12-10.json")
        right = [3.52, -21.68, -1.17, 17.22, -14.65, -33.4, -4.88, 5.09, 6.26, 10.18, 18.0, -12.89]
        placements = [
            {"panel": 3, "keys": [55, 62, 65, 71], "root_key": 55, "temperament_cents": right},
            {"panel": 2, "keys": [48, 52, 55], "root_key": 48, "temperament_cents": [0.0] * 4 + [-13.7] + [0.0] * 7},
            {"panel": 3, "keys": [55, 65], "root_key": 55, "temperament_cents": None},
        ]
        to, source = runner.pot_law_measured_to(narrow)
        with unittest.mock.patch.object(runner, "POT_LAW_MEASURED_TO", to), \
                unittest.mock.patch.object(runner, "POT_LAW_SOURCE", source):
            out = io.StringIO()
            runner.dry_run(Stub(placements=placements), self.plan(), out=out)
            (row,) = [line for line in out.getvalue().splitlines() if "pot law past its last reading" in line]
            self.assertIn("F at 7/4 over G on RIGHT (-33.4, 2 chords)", row)
            self.assertIn("Bb at 7/4", row, "movements I and III still hold JI on C")
            self.assertNotIn("CENTER", row)
            self.assertNotIn("C# ", row, "C# is sent at -21.68 on RIGHT, but no chord there sounds it")
            out = io.StringIO()
            runner.dry_run(Stub(), self.plan(), out=out)
            self.assertIn("II: not known", out.getvalue(), "a dry run with no placements says so")

    def test_the_wide_table_reads_down_past_the_7_4_pots(self):
        # The wide sweep (330 to 700) reads down to about -36 cents, so F at -33.4 on RIGHT is
        # inside it and the row names no pot.
        wide = os.path.join(os.path.dirname(os.path.dirname(HERE)), "reference", "calibration", "pot_law.json")
        to, source = runner.pot_law_measured_to(wide)
        self.assertLess(to, -33.4, source)

    def test_the_glide_arrives_with_time_to_hear_the_just_chord(self):
        # On 2026-12-10 the last glide step went at 144 s and the chord ended at 146 s, so the
        # 7-limit chord the movement glides to sounded for 2 s. It holds at least 8 s, and the
        # piece keeps its 15:00.
        plan = self.plan()
        glide = [t for t, movement, tool, *_ in plan if movement == "I" and tool == "set_microtuning"]
        self.assertEqual(len(glide), runner.GLIDE_STEPS + 1)
        held = score.GLIDE_END_S - max(glide)
        self.assertGreaterEqual(held, runner.JI_HOLD_MIN_S)
        self.assertGreaterEqual(runner.JI_HOLD_MIN_S, 8.0)
        self.assertEqual(score.PIECE_S, 900.0)
        self.assertLess(score.GLIDE_END_S, score.MOVEMENTS["II"]["window"][0], "the chord ends before the rotation")

    def test_the_pair_is_heard_locked_and_alone_before_the_melody(self):
        # On the second synth run (2026-12-10) the drone started at 571 s and settled 26.94 s
        # later; the melody came in at 600 s, so the locked pair sounded 2 s alone. After a settle
        # that long the pair holds at least a minute alone, and the piece keeps its 15:00.
        plan = self.plan()
        (drone_at,) = [t for t, _, tool, *_ in plan if tool == "hold_beating_drone"]
        (melody_at,) = [t for t, movement, tool, *_ in plan if movement == "III" and tool == "play_midi_file"]
        self.assertEqual((drone_at, melody_at), (score.DRONE_START_S, score.MELODY_START_S))
        alone = melody_at - drone_at - score.DRONE_SETTLE_S_MEASURED
        self.assertGreaterEqual(score.DRONE_ALONE_MIN_S, 60.0)
        self.assertGreaterEqual(alone, score.DRONE_ALONE_MIN_S, f"the locked pair is alone {alone:.1f} s")
        self.assertEqual(score.PIECE_S, 900.0)
        notes = score.melody_notes()
        self.assertEqual(notes[0][0], score.MELODY_START_S, "the melody still starts on its first note")
        self.assertLessEqual(notes[-1][0] + notes[-1][1], score.MELODY_END_S)
        self.assertGreater(len(notes), 30, "the shorter melody still has its phrases")

    def test_the_worst_beat_row_covers_every_pair_of_a_chord(self):
        # The row read only pairs against each chord's bass. On 2026-12-10 the G7 voicing's F4
        # against B5 (20/7 over G) beat 2.47 to 2.78 Hz in 3 chords, a pair it never named. The
        # worst pair by the model is the same shape a step higher, Bb7's Ab4 against D6, also
        # 20/7 over the root and also not against the bass.
        worst, (start, lo, hi) = runner.worst_pair_beat()
        self.assertEqual((lo, hi), (68, 86), f"Ab4 against D6 at {start} s")
        self.assertAlmostEqual(runner.residual_beat_hz(65, 83, 1.0, 55),
                               20 * runner.key_hz(65) * (2 ** (1 / 1200) - 1), places=9)
        self.assertAlmostEqual(runner.residual_beat_hz(68, 86, 1.0, 58),
                               20 * runner.key_hz(68) * (2 ** (1 / 1200) - 1), places=9)
        bass_only = max(runner.residual_beat_hz(keys[0], k, runner.POT_STEP_CENTRE)
                        for _, _, keys in score.progression_chords() for k in keys[1:])
        self.assertGreater(runner.residual_beat_hz(65, 83, runner.POT_STEP_CENTRE, 55), bass_only,
                           "the measured pair beats faster than any pair against a bass")
        self.assertGreaterEqual(worst, runner.residual_beat_hz(65, 83, runner.POT_STEP_CENTRE, 55))
        rows = {what: (figure, source) for what, figure, source in runner.tolerances()}
        (row,) = [w for w in rows if w.startswith("worst residual beat")]
        self.assertIn("every pair", row)
        self.assertIn("keys 68 and 86", rows[row][1])

    def test_the_pot_law_row_reads_the_law_the_workstation_plans_with(self):
        # Without a table the curve's -18.86 holds. A table (format ps3300-pot-law/2) that reads
        # lower on all three panels moves the row's edge to the highest of their low ends, each
        # panel's low end the highest first value over its levels and its pots'; a panel left out
        # plans through the curve, so -18.86 holds, as it does when a table stops above it.
        import tempfile
        self.assertEqual(runner.pot_law_measured_to("/nonexistent/pot_law.json")[0], -18.86)

        def panel(low, pot_low=None):
            p = {"levels": [[low, 511, -1.0], [512, 630, 0.0]]}
            if pot_low is not None:
                p["pots"] = {"D": {"levels": [[pot_low, 511, -1.0], [512, 630, 0.0]]}}
            return p
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "pot_law.json")
            for panels, want in (
                ({"LEFT": panel(384), "CENTER": panel(384, 394), "RIGHT": panel(390)}, -23.63),
                ({"LEFT": panel(384), "CENTER": panel(384)}, -18.86),
                ({"LEFT": panel(440), "CENTER": panel(384), "RIGHT": panel(384)}, -18.86),
            ):
                with open(path, "w") as f:
                    json.dump({"format": "ps3300-pot-law/2", "panels": panels}, f)
                got, source = runner.pot_law_measured_to(path)
                self.assertAlmostEqual(got, want, places=2)
                self.assertIn("pot_law.json", source)
        if not os.path.exists(runner.POT_LAW_TABLE):
            self.assertEqual(runner.POT_LAW_MEASURED_TO, -18.86, "no table ships, so the curve's edge holds")

    def test_the_cc_map_is_bit_replication(self):
        # cc_to_ten_bit is codec::cc_to_ten_bit, (v << 3) | (v >> 4), as the night glides of
        # 2026-12-10 measured (FINE CC 12 at 96.25, CC 114 at 919.71). Seen failing with
        # rounding, v * 1023 / 127, which gives 97 and 918.
        self.assertEqual((runner.cc_to_ten_bit(12), runner.cc_to_ten_bit(114)), (96, 919))
        self.assertTrue(all(runner.cc_to_ten_bit(v) == (v << 3) | (v >> 4) for v in range(128)))
        self.assertAlmostEqual(runner.ten_bit_cents(96), -52 / 64 * 100, places=9)
        self.assertAlmostEqual(runner.ten_bit_cents(919), 50 / 63 * 100, places=9)

    def test_the_interval_row_says_it_covers_movement_ii(self):
        # Movement I plays all six keys on all three panels, so "one interval inside a panel" does
        # not describe it; the row names the movement it covers.
        rows = [what for what, _, _ in runner.tolerances()]
        (row,) = [w for w in rows if w.startswith("one interval inside a panel")]
        self.assertIn("movement II only", row)

    def test_the_glide_moves_each_pot_at_most_one_and_a_half_cents_a_step(self):
        for k in range(1, runner.GLIDE_STEPS + 1):
            a, b = runner.glide_cents(k - 1), runner.glide_cents(k)
            self.assertLessEqual(max(abs(x - y) for x, y in zip(a, b)), 1.5)

    def test_a_refused_dry_run_is_printed_and_the_rest_still_run(self):
        stub, out = Stub(fail_on="hold_beating_drone"), io.StringIO()
        runner.dry_run(stub, self.plan(), out=out)
        self.assertIn("REFUSED", out.getvalue())
        self.assertEqual(stub.calls[-1][0], "play_midi_file", "the melody's dry run still ran")


class Perform(unittest.TestCase):
    def test_the_piece_records_from_the_first_call_to_the_last(self):
        stub, clock, out = Stub(), Clock(), io.StringIO()
        job = runner.perform(stub, runner.steps("/tmp/score.mid", "s"), clock=clock, sleep=clock.sleep, out=out)
        tools = [t for t, _ in stub.calls]
        self.assertEqual(tools[:4], ["get_synth_status_and_patch"] + ["play_midi_file"] * 3)
        self.assertTrue(all(a.get("dry_run") is True for _, a in stub.calls[1:4]), "the three files are asked for, not played")
        self.assertEqual(stub.calls[4], ("record_session", {"action": "start", "name": "s", "include_mic": False}))
        self.assertEqual(stub.calls[-2][0], "record_session")
        self.assertEqual(stub.calls[-1][0], "get_job")
        self.assertTrue(all("dry_run" not in a for _, a in stub.calls[4:]))
        self.assertAlmostEqual(clock.t, runner.STOP_AT_S)
        self.assertEqual(job["state"], "done")

    def test_a_midi_file_the_server_refuses_stops_the_run_before_it_records(self):
        # The server answers a refused file with an error, and a plan it cannot play with plan_error.
        class Refuses(Stub):
            def call(self, tool, args):
                if tool == "play_midi_file" and args["start_s"] == self.at:
                    self.calls.append((tool, dict(args)))
                    if self.as_error:
                        raise runner.ToolError("play_midi_file: Use a file in the approved input folder.")
                    return {"plan_error": "the plan is refused."}
                return super().call(tool, args)

        steps = runner.steps("/tmp/score.mid", "s")
        for at in [args["start_s"] for _, _, tool, args, _, _ in steps if tool == "play_midi_file"]:
            for as_error, why in ((True, "approved input folder"), (False, "the plan is refused")):
                stub, clock = Refuses(), Clock()
                stub.at, stub.as_error = at, as_error
                with self.assertRaises(runner.ToolError) as caught:
                    runner.perform(stub, steps, clock=clock, sleep=clock.sleep, out=io.StringIO())
                self.assertIn(why, str(caught.exception))
                self.assertIn("Nothing was played or recorded", str(caught.exception))
                for tool, args in stub.calls[1:]:
                    self.assertEqual((tool, args.get("dry_run")), ("play_midi_file", True), "only dry runs went out")

    def test_with_no_app_running_it_says_so_in_one_line(self):
        import socket

        import mcp  # scripts/measure/mcp.py, on the path the runner set

        # A port that was free a moment ago, so nothing answers on it.
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        self.assertNotEqual(port, 3300)
        with unittest.mock.patch.object(mcp, "URL", f"http://127.0.0.1:{port}/mcp"):
            for argv in (["--dry-run"], []):
                with self.assertRaises(SystemExit) as caught:
                    runner.main(argv)
                said = str(caught.exception)
                self.assertIn("Start the app", said)
                self.assertNotIn("\n", said)

    def test_a_refusal_panics_and_still_writes_the_manifest(self):
        stub, clock = Stub(fail_on="hold_beating_drone"), Clock()
        with self.assertRaises(runner.ToolError):
            runner.perform(stub, runner.steps("/tmp/score.mid", "s"), clock=clock, sleep=clock.sleep, out=io.StringIO())
        tools = [t for t, _ in stub.calls]
        self.assertEqual(tools[-2:], ["stop_trajectory_and_panic", "record_session"])
        self.assertEqual(stub.calls[-1][1], {"action": "stop"})

    def test_a_dropped_connection_mid_piece_panics_and_still_writes_the_manifest(self):
        class Drops(Stub):
            def call(self, tool, args):
                if tool == "hold_beating_drone" and not any(t == tool for t, _ in self.calls):
                    self.calls.append((tool, dict(args)))
                    raise ConnectionResetError(54, "Connection reset by peer")
                return super().call(tool, args)

        stub, clock = Drops(), Clock()
        with self.assertRaises(ConnectionResetError):
            runner.perform(stub, runner.steps("/tmp/score.mid", "s"), clock=clock, sleep=clock.sleep, out=io.StringIO())
        tools = [t for t, _ in stub.calls]
        self.assertEqual(tools[-2:], ["stop_trajectory_and_panic", "record_session"])
        self.assertEqual(stub.calls[-1][1], {"action": "stop"})

    def test_the_http_client_names_the_tool_when_the_transport_fails(self):
        import socket
        import urllib.error

        for err in (urllib.error.URLError("refused"), socket.timeout("timed out"), ConnectionResetError(54, "reset"), ValueError("bad JSON")):
            class Mcp:
                TOOL_TIMEOUT_S = 600.0

                def call(self, sid, tool, args, timeout=None, err=err):
                    raise err

            client = object.__new__(runner.HttpClient)
            client._mcp, client._sid = Mcp(), "sid"
            with self.assertRaises(runner.ToolError) as caught:
                client.call("play_midi_file", {})
            self.assertIn("play_midi_file", str(caught.exception))

    def test_no_synth_no_start(self):
        class Off(Stub):
            def call(self, tool, args):
                if tool == "get_synth_status_and_patch":
                    self.calls.append((tool, args))
                    return {"connection": {"state": "disconnected"}, "midi_mode": "multi_channel"}
                return super().call(tool, args)

        stub = Off()
        with self.assertRaises(runner.ToolError):
            runner.perform(stub, runner.steps("/tmp/score.mid", "s"), out=io.StringIO())
        self.assertEqual([t for t, _ in stub.calls], ["get_synth_status_and_patch"], "nothing after a failed status check")

    def test_a_dead_session_neither_swallows_the_error_nor_skips_the_cleanup(self):
        # 2026-12-10: the error path sent PANIC and the recording's stop to the session that had
        # just expired, so neither arrived, and the stop's own error replaced the first one.
        class Dead(Stub):
            def __init__(self):
                super().__init__(fail_on="hold_beating_drone")
                self.dead = False
                self.spare = Stub()

            def call(self, tool, args):
                if self.dead:
                    self.calls.append((tool, dict(args)))
                    raise runner.ToolError(f"{tool}: the session is gone")
                if tool == self.fail_on:
                    self.dead = True
                return super().call(tool, args)

            def fresh(self):
                return self.spare

        stub, clock = Dead(), Clock()
        with self.assertRaises(runner.ToolError) as caught:
            runner.perform(stub, runner.steps("/tmp/score.mid", "s"), clock=clock, sleep=clock.sleep, out=io.StringIO())
        self.assertIn("refused by the stub", str(caught.exception), "the error that stopped the piece is the one raised")
        self.assertEqual(stub.spare.calls, [("stop_trajectory_and_panic", {}), ("record_session", {"action": "stop"})])

    def test_every_wait_pings_the_session(self):
        stub, clock = Stub(), Clock()
        runner.perform(stub, runner.steps("/tmp/score.mid", "s"), clock=clock, sleep=clock.sleep, out=io.StringIO())
        # The longest wait is 420 s (2:30 to 9:30), so at least 6 pings there alone.
        self.assertGreaterEqual(stub.pings, 6)


class FakeServer:
    """An MCP endpoint on an ephemeral loopback port, never the workstation's 3300. Like rmcp
    3.12.1's LocalSessionManager it drops a session that sent nothing for `idle_s` on `clock` and
    answers its requests 404 "Not Found: Session not found". Tool calls answer as Stub does.
    `refuse` names a tool answered with isError; `kill_after` a tool whose first answer ends its
    session; `always_404` answers every ping and tool call 404; `slow` is (tool, seconds): that tool
    answers after the seconds pass, in real time."""

    def __init__(self, clock, idle_s=300.0, refuse=None, kill_after=None, always_404=False, slow=None):
        self.clock, self.idle_s, self.refuse, self.kill_after, self.always_404 = clock, idle_s, refuse, kill_after, always_404
        self.slow = slow
        self.sessions = {}
        self.calls = []
        self.dropped = []
        self.pings = 0
        self.longest_gap = 0.0
        self.next = 0
        self.lock = threading.Lock()
        self.stub = Stub()
        fake = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def answer(self, code, body=b"", headers=()):
                self.send_response(code)
                for k, v in headers:
                    self.send_header(k, v)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_DELETE(self):
                with fake.lock:
                    fake.sessions.pop(self.headers.get("Mcp-Session-Id"), None)
                self.answer(200)

            def do_POST(self):
                msg = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                if fake.slow and msg.get("method") == "tools/call" and msg["params"]["name"] == fake.slow[0]:
                    import time
                    time.sleep(fake.slow[1])
                self.answer(*fake.handle(self.headers.get("Mcp-Session-Id"), msg))

        class Server(ThreadingHTTPServer):
            def server_bind(self):
                # HTTPServer.server_bind looks up the host's full name, which took 35 s here.
                socketserver.TCPServer.server_bind(self)
                self.server_name, self.server_port = self.server_address[:2]

        self.httpd = Server(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.httpd.server_address[1]}/mcp"
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def stop(self):
        self.httpd.shutdown()
        self.httpd.server_close()

    def handle(self, sid, msg):
        reply = lambda result: json.dumps({"jsonrpc": "2.0", "id": msg.get("id"), "result": result}).encode()  # noqa: E731
        with self.lock:
            now, method = self.clock(), msg.get("method")
            if method == "initialize":
                self.next += 1
                sid = f"s{self.next}"
                self.sessions[sid] = now
                return 200, reply({}), [("Mcp-Session-Id", sid)]
            last = self.sessions.get(sid)
            if last is None or now - last > self.idle_s or (self.always_404 and method != "notifications/initialized"):
                self.sessions.pop(sid, None)
                self.dropped.append((sid, method))
                return 404, b"Not Found: Session not found", []
            self.longest_gap = max(self.longest_gap, now - last)
            self.sessions[sid] = now
            if method == "notifications/initialized":
                return 202, b"", []
            if method == "ping":
                self.pings += 1
                return 200, reply({}), []
            tool, args = msg["params"]["name"], msg["params"]["arguments"]
            self.calls.append((sid, tool, args))
            if tool == self.refuse:
                result = {"content": [{"type": "text", "text": "refused by the fake"}], "isError": True}
            else:
                result = {"content": [{"type": "text", "text": json.dumps(self.stub.call(tool, args))}]}
            if tool == self.kill_after:
                self.kill_after = None
                self.sessions.pop(sid, None)
            return 200, reply(result), []


class Sessions(unittest.TestCase):
    """The runner's HttpClient against FakeServer, through scripts/measure/mcp.py."""

    def setUp(self):
        import mcp  # scripts/measure/mcp.py, on the path the runner set
        self.mcp, self.saved_url = mcp, mcp.URL

    def tearDown(self):
        self.mcp.URL = self.saved_url

    def serve(self, clock, **kw):
        fake = FakeServer(clock, **kw)
        self.addCleanup(fake.stop)
        self.assertNotIn(":3300/", fake.url)
        self.mcp.URL = fake.url
        return fake

    def play(self, fake, clock, out=None):
        client = runner.HttpClient()
        self.addCleanup(client.close)
        job = runner.perform(client, runner.steps("/tmp/score.mid", "s"), clock=clock, sleep=clock.sleep, out=out or io.StringIO())
        return client, job

    def test_the_420_s_wait_before_movement_iii_keeps_its_session(self):
        # 2026-12-10: no request between 2:30 and 9:30, and the server dropped the session at 300 s.
        clock = Clock()
        fake = self.serve(clock)
        client, job = self.play(fake, clock)
        self.assertEqual(fake.dropped, [], "no request was refused")
        self.assertEqual(client.reopened, 0)
        self.assertLessEqual(fake.longest_gap, runner.KEEP_ALIVE_EVERY_S)
        self.assertEqual(len({sid for sid, _, _ in fake.calls}), 1, "one session from start to end")
        self.assertIn(("record_session", {"action": "stop"}), [(t, a) for _, t, a in fake.calls])
        self.assertEqual(job["state"], "done")

    def test_a_dropped_session_is_reopened_and_the_call_goes_once(self):
        clock = Clock()
        fake = self.serve(clock, kill_after="play_midi_file")
        out = io.StringIO()
        client, job = self.play(fake, clock, out)
        self.assertEqual(len(fake.dropped), 1, fake.dropped)
        self.assertEqual(client.reopened, 1)
        tools = [t for _, t, _ in fake.calls]
        self.assertEqual(tools.count("set_microtuning"), runner.GLIDE_STEPS + 2, "each step sent once")
        self.assertEqual(len({sid for sid, _, _ in fake.calls}), 2)
        self.assertIn("dropped the session 1 time", out.getvalue())
        self.assertEqual(job["state"], "done")

    def test_a_404_says_the_server_dropped_the_session(self):
        fake = self.serve(Clock(), always_404=True)
        client = runner.HttpClient()
        self.addCleanup(client.close)
        with self.assertRaises(runner.SessionLost) as caught:
            client.call("set_microtuning", {})
        text = str(caught.exception)
        self.assertNotIn("no answer", text)
        for part in ("set_microtuning", "404", "Session not found", "no longer knows the session"):
            self.assertIn(part, text)
        self.assertEqual(len(fake.dropped), 2, "the first session and the one opened for the retry")

    def test_a_tool_call_waits_longer_than_a_ping(self):
        # On 2026-12-10 every request waited 30 s, so a tool call that ran longer read as "no answer
        # from the server". Scaled down: pings and set-up wait 0.3 s, a tool call answers after
        # 0.8 s and is waited for; a ping to a server that stalls past the quick limit still fails.
        # Seen failing with the runner's call on the quick limit: "no answer from the server:
        # timed out".
        saved = (self.mcp.QUICK_TIMEOUT_S, self.mcp.TOOL_TIMEOUT_S)
        self.addCleanup(lambda: (setattr(self.mcp, "QUICK_TIMEOUT_S", saved[0]), setattr(self.mcp, "TOOL_TIMEOUT_S", saved[1])))
        self.mcp.QUICK_TIMEOUT_S, self.mcp.TOOL_TIMEOUT_S = 0.3, 5.0
        fake = self.serve(Clock(), slow=("calibrate_tuning", 0.8))
        client = runner.HttpClient()
        self.addCleanup(client.close)
        client.call("calibrate_tuning", {"panels": [1, 2, 3], "pot_gains": True})
        self.assertEqual([t for _, t, _ in fake.calls], ["calibrate_tuning"])
        client.keep_alive()
        self.assertEqual(fake.pings, 1)
        with self.assertRaises(OSError):
            self.mcp.call(client._sid, "calibrate_tuning", {}, timeout=0.3)

    def test_after_an_error_the_cleanup_goes_on_a_new_session_and_the_error_stays(self):
        clock = Clock()
        fake = self.serve(clock, refuse="hold_beating_drone", kill_after="hold_beating_drone")
        out = io.StringIO()
        with self.assertRaises(runner.ToolError) as caught:
            self.play(fake, clock, out)
        self.assertIn("refused by the fake", str(caught.exception))
        (piece,) = {sid for sid, t, _ in fake.calls if t == "hold_beating_drone"}
        after = [(sid, t, a) for sid, t, a in fake.calls if t in ("stop_trajectory_and_panic", "record_session") and a != {
            "action": "start", "name": "s", "include_mic": False}]
        self.assertEqual([(t, a) for _, t, a in after], [("stop_trajectory_and_panic", {}), ("record_session", {"action": "stop"})])
        self.assertTrue(all(sid != piece for sid, _, _ in after), "on a session of their own")
        self.assertIn("cleanup: record_session done", out.getvalue())


if __name__ == "__main__":
    unittest.main()
