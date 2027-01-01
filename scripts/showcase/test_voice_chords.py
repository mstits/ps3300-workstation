"""Offline tests for the clip where a generated voice plays chords. No synth and no workstation: the
runner talks to a stub that records every call.

    python3 -I scripts/showcase/test_voice_chords.py
"""
import array
import io
import math
import os
import re
import sys
import unittest
import wave

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import voice_chords as r  # noqa: E402

VOICE = os.path.join(HERE, "..", "..", "corpus", "voice", f"{r.TAKE}.wav")
SUNG_DBFS = -45.0


def onsets(path, step_s=0.05):
    """The moments the take's level rises over SUNG_DBFS, to `step_s`."""
    with wave.open(path) as w:
        rate, x = w.getframerate(), array.array("h", w.readframes(w.getnframes()))
    n, out, on = int(rate * step_s), [], False
    for i in range(len(x) // n):
        block = x[i * n:(i + 1) * n]
        rms = math.sqrt(sum(v * v for v in block) / n) / 32768
        loud = rms > 0 and 20 * math.log10(rms) > SUNG_DBFS
        if loud and not on:
            out.append(round(i * step_s, 2))
        on = loud
    return out


class Clock:
    def __init__(self):
        self.t = 0.0

    def __call__(self):
        return self.t

    def sleep(self, s):
        self.t += max(0.0, s)


class Stub:
    """Records every call. `status` is what the status says besides, `fails` the error a tool answers with,
    and `taken` whether another session has control."""

    def __init__(self, state="running", status=None, fails=None, taken=False):
        self.calls, self.state = [], state
        self.status, self.fails, self.taken = status or {}, fails or {}, taken

    def sent(self):
        """The calls that change something, in order."""
        return [t for t, _ in self.calls if t not in ("get_synth_status_and_patch", "get_job")]

    def call(self, tool, args):
        self.calls.append((tool, dict(args)))
        if tool in self.fails:
            raise self.fails[tool]
        if tool == "get_synth_status_and_patch":
            return {**self.status, "connection": {"state": "connected"}, "midi_mode": "multi_channel", "control": {
                "your_session": "MCP session 7 (probe)", "you_hold_it": not self.taken, "last_window_takeover": None,
                "lease": {"holder": "MCP session 9 (probe)" if self.taken else "MCP session 7 (probe)"}}}
        if tool == "get_job":
            return {"state": self.state, "reason": "the level guard stopped it"}
        return {"job_id": "job-7"} if tool == "replay_voice" else {}

    def keep_alive(self):
        pass

    def fresh(self):
        return self


class Take(unittest.TestCase):
    def test_the_notes_begin_where_the_clip_says(self):
        self.assertEqual(onsets(VOICE), list(r.NOTES_S))

    def test_the_clip_holds_all_three_notes_in_ten_seconds(self):
        self.assertLess(r.CLIP_S[0], r.NOTES_S[0])
        self.assertGreater(r.CLIP_S[1], r.NOTES_S[-1] + 2)
        self.assertLessEqual(r.CLIP_S[1] - r.NOTES_S[0], 12)


class Policy(unittest.TestCase):
    """What the first take on the synth had from the player's sound and settings, and the clip has now."""

    def setUp(self):
        # Seen failing with the call as it was, {"factory": "sing"}: no policy of the clip's own to look at.
        self.policy = r.CALL[1]["policy"]
        self.rules = {x["id"]: x for x in self.policy["rules"]}

    def test_no_setting_of_the_window_gets_in(self):
        # A named mode runs with SLOPPY and the speed of Sing's chords as they are set. SLOPPY at 50 percent sent
        # the vibrato's depth a step too far.
        self.assertNotIn("factory", r.CALL[1])
        self.assertNotIn("sloppy", self.policy)
        self.assertEqual([self.policy["sung_notes"][k] for k in ("change_ms", "release_ms", "centre_ms")], [80.0, 150.0, 200.0])

    def test_the_vibrato_ends_on_the_steps_of_the_design(self):
        for panel, step in ((1, 1), (2, 2)):
            self.assertEqual(round(self.rules[f"vibrato_{panel}"]["map"]["to"][1] * 127), step)

    def test_no_chord_rings_longer_than_the_sound_itself(self):
        # Seen failing with the rule's 0.7: on the synth the old chord then fell 15 dB in a second.
        setup = self.policy["setup"]
        for panel in self.rules["release"]["target"]["panels"]:
            self.assertEqual(self.rules["release"]["map"]["to"][1], setup[f"panel_{panel}"]["em_release"])
        self.assertLessEqual(self.rules["release"]["map"]["to"][1], 0.55)

    def test_amp_mod_is_off_and_only_a_fry_voice_turns_it_on(self):
        self.assertEqual([self.policy["setup"][p]["amp_mod_on"] for p in r.cp.PANELS], [False] * 3)
        self.assertEqual([s["id"] for s in self.policy["switches"] if "amp_mod_on" in str(s["patch"])], ["fry"])


def source(name):
    with open(os.path.join(HERE, "..", "..", "crates", "ps3300-core", "src", name), encoding="utf-8") as f:
        return f.read()


def constants():
    """The plain constants of policy.rs, by name: a number, or a list of them. A range of whole numbers, written
    85..=96, is the list of them all."""
    out = {}
    for name, value in re.findall(r"^pub const ([A-Z0-9_]+): [^=]+= ([^;]+);", source("policy.rs"), re.M):
        numbers = re.fullmatch(r"\[?(-?[\d._]+(?:, -?[\d._]+)*)\]?", value)
        whole = re.fullmatch(r"(\d+)\.\.=(\d+)", value)
        if whole:
            out[name] = list(range(int(whole[1]), int(whole[2]) + 1))
        elif numbers:
            read = [float(x) for x in numbers[1].split(", ")]
            out[name] = read if value.startswith("[") else read[0]
    return out


def mg1_knob(hz):
    """Where MG1's knob stands for a rate, by the app's table of it in curves.rs, read between two points as the
    app does: the rate by its logarithm."""
    table = re.search(r"static MG1_RATE: Curve = .*?interp: Interp::Log,.*?Shape::Table\(&\[(.*?)\]\)", source("curves.rs"), re.S)[1]
    points = [(float(k), math.log(float(v))) for k, v in re.findall(r"\(([\d.]+), ([\d.]+)\)", table)]
    for (k0, g0), (k1, g1) in zip(points, points[1:]):
        if g0 <= math.log(hz) <= g1:
            return k0 + (k1 - k0) * (math.log(hz) - g0) / (g1 - g0)
    raise AssertionError(f"{hz} Hz is past the table")


class LikeSing(unittest.TestCase):
    """The clip's policy is a copy of Sing's. When one of the numbers read here changes in the app, these say that
    the clip did not. Not read: what the app writes as a plain number inside sing_mode. SING_RING_RELEASE is left
    out on purpose (see RELEASE in voice_chords.py), and sing_mode itself does not use SING_QUICK_MS."""

    def setUp(self):
        self.app, self.policy = constants(), r.CALL[1]["policy"]
        self.rules = {x["id"]: x for x in self.policy["rules"]}
        self.hiss = next(s for s in self.policy["switches"] if s["id"] == "hiss")

    def test_the_levels_are_those_at_the_sensitivity_stage_starts_with(self):
        # Seen failing with every level 6 dB off.
        app, s = self.app, self.app["STAGE_SENSITIVITY_DB"]

        def moved(levels):
            return [x - s for x in levels]
        self.assertEqual(self.policy["voice_gate_dbfs"], app["SM7DB_GATE_DBFS"] - s)
        self.assertEqual(self.policy["sung_notes"]["on_level_dbfs"], app["SING_ON_LEVEL_DBFS"] - s)
        self.assertEqual([self.hiss["on_at"], self.hiss["off_at"]], moved(app["SING_HISS_SWITCH_DBFS"]))
        for name in ("lead", "bloom_2"):
            self.assertEqual(self.rules[name]["duck"]["from"], moved(app["VOICE_DUCK_DBFS"]))
        for name in ("hiss_level", "hiss_open"):
            self.assertEqual(self.rules[name]["map"]["from"], moved(app["CONSONANT_LEVELS_DBFS"]))

    def test_left_bends_with_the_voice_and_the_others_stay_on_the_note(self):
        # Seen failing with CENTER's bend on the voice's own pitch.
        self.assertEqual([self.rules[f"bend_{p}"]["input"] for p in (1, 2, 3)],
                         ["voice_pitch_off_cents", "voice_chord_off_cents", "voice_chord_off_cents"])
        for p, c in enumerate(self.app["SING_CHORUS_CENTS"], 1):
            self.assertEqual(sum(self.rules[f"bend_{p}"]["map"]["to"]) / 2, c)

    def test_the_numbers_are_sings_but_for_the_longest_release(self):
        app, maps, notes = self.app, {k: v["map"] for k, v in self.rules.items()}, self.policy["sung_notes"]
        for name, end, constant in (("lead", "from", "SING_LEAD_DB"), ("bloom_2", "from", "SING_BLOOM_DB"), ("bloom_3", "from", "SING_BLOOM_DB"),
                                    ("bright", "from", "SING_BRIGHT_DB"), ("bright", "to", "SING_CUTOFF"), ("attack_1", "from", "SING_NOTE_MS"),
                                    ("attack_2", "from", "SING_NOTE_MS"), ("release", "from", "SING_RING_MS"),
                                    ("vibrato_1", "from", "SING_STRAIGHT_MS"), ("vibrato_2", "from", "SING_STRAIGHT_MS"),
                                    ("register", "to", "SING_REGISTER_RESO"), ("breath", "from", "SING_BREATH_SPREADS"),
                                    ("breath", "to", "SING_AIR_RESO")):
            self.assertEqual(maps[name][end], app[constant], f"{name}, {end}")
        self.assertEqual(list(r.VIBRATO_STEPS), app["SING_VIBRATO_STEPS"])
        self.assertEqual(r.RELEASE, app["SING_RELEASE"])
        self.assertEqual(maps["release"]["to"][0], app["SING_SHORT_RELEASE"])
        self.assertEqual([v["semitones"] for v in notes["voices"]], app["SING_INTERVALS"])
        self.assertEqual(self.policy["panel_detune_cents"], app["SING_DETUNE_CENTS"])
        for key, constant in (("transpose_semitones", "SING_TRANSPOSE"), ("change_cents", "SING_CHANGE_CENTS"), ("change_ms", "SING_CHANGE_MS"),
                              ("onset_ms", "SING_ONSET_MS"), ("release_ms", "SING_RELEASE_MS"), ("ornament_ms", "SING_ORNAMENT_MS"),
                              ("centre_ms", "SING_CENTRE_MS")):
            self.assertEqual(notes[key], app[constant], key)

    def test_the_attacks_and_the_vibratos_rates(self):
        # Seen failing with SING_ATTACK changed in the app, each of its three numbers, and with either rate.
        setup, attack = self.policy["setup"], self.app["SING_ATTACK"]
        self.assertEqual([setup[p]["em_attack"] for p in r.cp.PANELS], attack)
        self.assertEqual([self.rules[f"attack_{p}"]["map"]["to"] for p in (1, 2)], [[0.0, attack[0]], [0.0, attack[1]]])
        # The clip has the knob to four places.
        self.assertEqual([setup[p]["mg1_freq"] for p in r.cp.PANELS[:2]], [round(mg1_knob(hz), 4) for hz in self.app["SING_VIBRATO_HZ"]])

    def test_the_times_and_the_hiss(self):
        # Seen failing with each of these constants changed in the app, one at a time.
        app, rules = self.app, self.rules
        for names, constant in ((("bend_1", "bend_2", "bend_3"), "SING_BEND_SMOOTHING_MS"), (("register",), "SING_REGISTER_SMOOTHING_MS"),
                                (("breath",), "SING_AIR_SMOOTHING_MS"),
                                (("hiss_level", "hiss_open", "hiss_1", "hiss_2", "hiss_3"), "CONSONANT_SMOOTHING_MS")):
            for name in names:
                self.assertEqual(rules[name]["smoothing_ms"], app[constant], name)
        self.assertEqual(self.hiss["smoothing_ms"], app["CONSONANT_SMOOTHING_MS"])
        for name in ("lead", "bloom_2"):
            duck = rules[name]["duck"]
            self.assertEqual([duck["attack_ms"], duck["release_ms"]], [app["VOICE_DUCK_ATTACK_MS"], app["VOICE_DUCK_RELEASE_MS"]], name)
        self.assertEqual(self.hiss["release_ms"], app["SING_HISS_LET_GO_MS"])
        self.assertEqual(self.hiss["patch"]["panel_3"]["em_release"], app["SING_HISS_RELEASE"])
        self.assertEqual(self.hiss["notes"], {"panel": 3, "keys": app["SING_HISS_KEYS"]})


class Play(unittest.TestCase):
    def play(self, stub):
        clock = Clock()
        r.play(stub, "take", clock=clock, sleep=clock.sleep, out=io.StringIO())
        return clock

    def test_it_records_the_run_and_ends_its_job(self):
        stub = Stub()
        self.assertAlmostEqual(self.play(stub).t, r.CLIP_S[1])
        self.assertEqual(stub.sent(), ["record_session", "replay_voice", "cancel_job", "record_session"])
        self.assertEqual(stub.calls[2:4], [("record_session", {"action": "start", "name": "take", "include_mic": False}), r.CALL])
        self.assertEqual(stub.calls[-2:], [("cancel_job", {"job_id": "job-7"}), ("record_session", {"action": "stop"})])

    def test_a_run_that_ended_early_is_an_error(self):
        # The level guard can stop the run, and the calls after it are accepted all the same. Seen
        # failing with the look at the job's state taken out of play(). The run is over, so a PANIC could
        # only stop what somebody else plays by now.
        stub = Stub(state="failed")
        self.assertIn("the level guard stopped it", str(self.stopped(stub)))
        self.assertEqual(stub.sent(), ["record_session", "replay_voice", "record_session"])

    def stopped(self, stub):
        """Play a take that ends in an error, and give that error."""
        with self.assertRaises((r.base.ToolError, KeyboardInterrupt)) as caught:
            self.play(stub)
        return caught.exception

    def test_nothing_starts_while_something_else_plays_and_that_goes_on(self):
        stub = Stub(status={"jobs": [{"job_id": "job-3", "tool": "run_policy", "state": "running"}]})
        self.assertIn("run_policy (job-3) is playing, so the clip was not started", str(self.stopped(stub)))
        self.assertEqual(stub.sent(), [])

    def test_a_start_the_app_refuses_sends_no_panic(self):
        # Something came on since the look, and a PANIC would stop it.
        stub = Stub(fails={"replay_voice": r.base.ToolError("replay_voice: job-3 (run_policy) is running")})
        self.assertIn("job-3", str(self.stopped(stub)))
        self.assertEqual(stub.sent(), ["record_session", "replay_voice", "record_session"])
        self.assertEqual(stub.calls[-1][1], {"action": "stop"})

    def test_a_recording_the_app_refuses_is_not_stopped(self):
        stub = Stub(fails={"record_session": r.base.ToolError("record_session: a session is being recorded")})
        self.stopped(stub)
        self.assertEqual(stub.sent(), ["record_session"])

    def test_ctrl_c_and_a_start_whose_answer_got_lost_end_in_panic(self):
        lost = r.base.ToolError("replay_voice: no answer from the server: timed out")
        lost.__cause__ = TimeoutError("timed out")
        for fails in ({"get_job": KeyboardInterrupt()}, {"replay_voice": lost}):
            stub = Stub(fails=fails)
            self.stopped(stub)
            self.assertEqual(stub.sent(), ["record_session", "replay_voice", "stop_trajectory_and_panic", "record_session"])

    def test_ctrl_c_once_another_session_has_control_sends_no_panic(self):
        stub = Stub(fails={"get_job": KeyboardInterrupt()}, taken=True)
        self.stopped(stub)
        self.assertEqual(stub.sent(), ["record_session", "replay_voice", "record_session"])


if __name__ == "__main__":
    unittest.main()
