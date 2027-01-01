"""Offline tests for rate_read.py: takes made with known moves missing, and a fake app. No synth,
no network.

    python3 -I scripts/measure/test_rate_read.py
"""
import concurrent.futures
import contextlib
import copy
import io
import json
import os
import signal
import sys
import tempfile
import unittest
from unittest import mock

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import rate_ladder as rl  # noqa: E402
import rate_read as rr  # noqa: E402
import spike_common as sc  # noqa: E402

SR = 48000
LEAD_MS = 1234.5                                # silence before the file starts, not on a 5 ms block
SWING = {"fine": 59.3, "volume": -5.0}          # cents and dB (reference/measured-response.md, 22 Dec)


def make_take(plan, lost, noise=0.003, drift_cents=8.0, jitter_ms=0.0, seed=1, only=None):
    """A take of the ladder in which some moves never arrive. `lost` maps a rung's index to the
    positions of its missing moves. The pitch drifts `drift_cents` up over the take on top of a slow
    wobble, and white noise at `noise` rms sits under a sawtooth of 0.18 rms. Returns the take
    and the number of audible moves per rung: a move that repeats the value in place makes none."""
    rng = np.random.default_rng(seed)
    n = int((LEAD_MS + plan["end_ms"] + 400) / 1000 * SR)
    ms = np.arange(n) / SR * 1000 - LEAD_MS
    track = {name: np.zeros(n) for name in SWING}
    heard, value = [], dict.fromkeys(SWING, False)
    for i, r in enumerate(plan["rungs"]):
        moves, last = 0, -1e9
        for k in range(r["sent"]):
            if k in lost.get(i, ()):
                continue
            away = k % 2 == 0
            at = max(r["start_ms"] + k * r["gap_ms"] + jitter_ms * rng.standard_normal(), last)
            last = at
            track[r["lane"]][ms >= at] = SWING[r["lane"]] * away
            moves += away != value[r["lane"]]
            value[r["lane"]] = away
        heard.append(moves)
    s = np.arange(n) / SR
    cents = track["fine"] + drift_cents * (s / s[-1] - 0.3) + 2 * np.sin(2 * np.pi * 0.3 * s)
    phase = 2 * np.pi * np.cumsum(sc.key_hz(plan["key"], plan["footage"]) * 2 ** (cents / 1200)) / SR
    x = 0.2 * sum(np.sin(k * phase) / k for k in range(1, 11)) * 10 ** (track["volume"] / 20)
    x[(ms < plan["note_on_ms"]) | (ms > plan["end_ms"])] = 0
    return x + noise * rng.standard_normal(n), heard


def drop(plan, share, seed):
    """Lose `share` of each rung's moves at random, the last one always kept."""
    rng = np.random.default_rng(seed)
    return {i: set(np.flatnonzero(rng.random(r["sent"] - 1) < share)) for i, r in enumerate(plan["rungs"])}


def counts(rows):
    return [r["heard"] for r in rows]


SEEDS = range(1, 31)


def missed(seed, lost, jitter_ms, noise):
    """(gap, per cent of the audible moves not counted, at rest after) per rung of one whole ladder."""
    plan, _ = rl.ladder(["fine", "volume"], rl.RUNGS)
    x, truth = make_take(plan, drop(plan, lost, seed), noise=noise, jitter_ms=jitter_ms, seed=seed)
    return [(r["gap_ms"], 100 * (n - r["heard"]) / n, r["rest"]) for r, n in zip(rr.read_take(x, SR, plan), truth)]


class Read(unittest.TestCase):
    def test_every_move_of_a_whole_take_is_counted(self):
        plan, _ = rl.ladder(["fine", "volume"], rl.RUNGS)
        x, truth = make_take(plan, {})
        rows = rr.read_take(x, SR, plan)
        self.assertEqual(truth, [r["sent"] for r in plan["rungs"]])
        self.assertEqual(counts(rows), truth)
        self.assertTrue(all(r["rest"] is True and not r["starts_off"] for r in rows), rows)


    def test_moves_that_never_arrived_are_missing_from_the_count(self):
        # 30% of every rung's messages lost, against noise and drift: about the share the notebook
        # did not hear at 1 ms (342 of 500).
        plan, _ = rl.ladder(["fine", "volume"], rl.RUNGS)
        for seed, noise in ((1, 0.001), (2, 0.003), (3, 0.006), (4, 0.01)):
            with self.subTest(seed=seed, noise=noise):
                x, truth = make_take(plan, drop(plan, 0.3, seed), noise=noise, seed=seed)
                rows = rr.read_take(x, SR, plan)
                self.assertTrue(all(h < r["sent"] for h, r in zip(truth, plan["rungs"])))
                self.assertEqual(counts(rows), truth)
                self.assertTrue(all(r["rest"] for r in rows), rows)

    def test_the_accuracy_table_holds_over_thirty_takes_a_row(self):
        # The table in docs/hyper-modulation.md section 1.4: the share of audible moves not counted,
        # least and most over the seeds and both lanes, in per cent. A count that came out high would
        # be below 0.
        exact = dict.fromkeys(rl.RUNGS, (0, 0))
        rows = {  # share lost, ms rms off its time, noise rms
            (0.0, 0.0, 0.01): exact,
            (0.3, 0.0, 0.01): exact,
            (0.3, 0.3, 0.003): {**exact, 1: (4, 14)},
            (0.3, 0.6, 0.003): {**exact, 3: (0, 2), 2: (0, 11), 1: (23, 39)},
        }
        with concurrent.futures.ProcessPoolExecutor() as pool:
            got = {row: list(pool.map(missed, SEEDS, *([v] * len(SEEDS) for v in row))) for row in rows}
        for row, want in rows.items():
            with self.subTest(row):
                self.assertEqual(len(got[row]), 30)
                self.assertTrue(all(rest for take in got[row] for _, _, rest in take))
                shares = {gap: [s for take in got[row] for g, s, _ in take if g == gap] for gap in rl.RUNGS}
                self.assertEqual({gap: (round(min(v)), round(max(v))) for gap, v in shares.items()}, want)
                self.assertGreaterEqual(min(map(min, shares.values())), 0)

    def test_a_slowest_rung_that_was_lost_does_not_hide_the_others(self):
        plan, _ = rl.ladder(["fine", "volume"], [10, 5, 2])
        # Rungs 0 and 3 are the 10 ms ones. In turn: moves 4 to 49 lost, all lost, and only one move
        # left, near the end, so that the next rung starts from the other value.
        for left in (range(4), (), (48,)):
            with self.subTest(left=list(left)):
                gone = set(range(50)) - set(left)
                x, truth = make_take(plan, {0: gone, 3: gone})
                rows = rr.read_take(x, SR, plan)
                self.assertEqual(counts(rows), truth)
                self.assertEqual([r["rest"] for r in rows], [left != (48,), True, True] * 2)
                self.assertEqual([r["starts_off"] for r in rows], [False, left == (48,), False] * 2)

    def test_the_swing_comes_from_a_rung_that_shows_it_whole(self):
        # At 10 ms the control was away a tenth of the time, so the 90th percentile falls on one of the
        # readings between the two values, at half the swing. At 5 ms the last move is lost.
        plan, _ = rl.ladder(["fine"], [10, 5, 2])
        t = np.arange(500, plan["end_ms"], 0.5)
        v = np.zeros(len(t))
        for r, moves in zip(plan["rungs"], (10, 99, 250)):
            for k in range(moves):
                v[t >= r["start_ms"] + k * r["gap_ms"]] = 59.3 * (k % 2 == 0)
        v = (v + np.roll(v, 1)) / 2 + 25 * t / 1000  # and it drifts 19 cents up from one rung to the next
        rows = rr.read_lane(t, v, plan["rungs"], rr.MIN_SWING["pitch"])
        self.assertEqual([(r["heard"], r["rest"]) for r in rows], [(10, True), (99, False), (249, True)])

    def test_a_note_that_stops_early_is_refused_not_read_as_loss(self):
        plan, _ = rl.ladder(["fine", "volume"], rl.RUNGS)
        whole, _ = make_take(plan, {})
        ms = np.arange(len(whole)) / SR * 1000 - LEAD_MS
        noise = 0.003 * np.random.default_rng(9).standard_normal(len(whole))
        for a, b in ((8300, 1e9), (9500, 1e9), (9900, 1e9), (4000, 4020)):  # the last one is a hole
            with self.subTest(a=a):
                x = np.where((ms >= a) & (ms < b), noise, whole)
                with self.assertRaisesRegex(ValueError, "the note stops at ") as e:
                    rr.read_take(x, SR, plan)
                self.assertAlmostEqual(float(str(e.exception).split()[4]), a, delta=12)

    def test_a_sound_before_the_first_rung_that_is_not_the_note_is_refused(self):
        plan, _ = rl.ladder(["fine"], [10])
        x, _ = make_take(plan, {})
        ms = np.arange(len(x)) / SR * 1000 - LEAD_MS
        x = np.where((ms > 500) & (ms < 985), 0.2 * np.sign(np.sin(2 * np.pi * 20 * ms / 1000)), x)
        with self.assertRaisesRegex(ValueError, "does not sound before the first rung"):
            rr.read_take(x, SR, plan)

    def test_a_control_that_moves_against_the_plan_is_not_a_loss(self):
        plan, _ = rl.ladder(["fine"], [10, 5])
        x, _ = make_take(plan, {})
        for r in plan["rungs"]:
            r["rest"], r["other"] = r["other"], r["rest"]
        with self.assertRaisesRegex(ValueError, "the other way"):
            rr.read_take(x, SR, plan)

    def test_a_lost_last_move_is_reported(self):
        plan, _ = rl.ladder(["fine", "volume"], [10, 3, 1])
        lost = drop(plan, 0.2, 5)
        for rung in (1, 3, 5):  # FINE at 3 ms, volume at 10 ms, volume at 1 ms: the last rung of all
            lost[rung].add(plan["rungs"][rung]["sent"] - 1)
            lost[rung].discard(plan["rungs"][rung]["sent"] - 2)
        lost[2].discard(0)      # the rungs after them start with the move that is then silent
        lost[4].discard(0)
        x, truth = make_take(plan, lost)
        rows = rr.read_take(x, SR, plan)
        self.assertEqual(counts(rows), truth)
        self.assertEqual([r["rest"] for r in rows], [True, False, True, False, True, False])
        self.assertEqual([r["starts_off"] for r in rows], [False, False, True, False, True, False])
        lines = rr.table(rows).splitlines()
        self.assertIn("rest NO", lines[1])
        self.assertIn("first move is silent", lines[2])

    def test_a_large_drift_is_not_a_move(self):
        # 150 cents up over the take, about 2.5 swings: a rest value taken once would be left behind.
        plan, _ = rl.ladder(["fine"], [10, 5, 2])
        x, truth = make_take(plan, drop(plan, 0.3, 6), drift_cents=150.0)
        rows = rr.read_take(x, SR, plan)
        self.assertEqual(counts(rows), truth)
        self.assertTrue(all(r["rest"] for r in rows), rows)

    def test_a_lane_that_shows_no_swing_is_not_read(self):
        # FINE never moves. No count of it is a count of lost messages: the control may not listen.
        plan, _ = rl.ladder(["fine", "volume"], [10, 2])
        x, truth = make_take(plan, {0: set(range(50)), 1: set(range(250))})
        rows = rr.read_take(x, SR, plan)
        self.assertEqual([(r["heard"], r["rest"]) for r in rows], [(None, None)] * 2 + [(n, True) for n in truth[2:]])
        lines = rr.table(rows).splitlines()
        self.assertEqual(lines[0], "fine    every  10 ms: sent  50, not read: no rung of this lane shows the control moving")
        self.assertIn("heard  50, rest yes", lines[2])

    def test_a_take_that_is_not_the_ladder_is_refused(self):
        plan, _ = rl.ladder(["fine"], [10])
        x, _ = make_take(plan, {})
        with self.assertRaisesRegex(ValueError, "not the ladder"):
            rr.read_take(x, SR, {**plan, "key": 83})
        with self.assertRaisesRegex(ValueError, "not the ladder"):
            rr.read_take(make_take(plan, {}, noise=0.05)[0], SR, plan)
        with self.assertRaisesRegex(ValueError, "no note"):
            rr.read_take(np.zeros(SR * 3), SR, plan)
        with self.assertRaisesRegex(ValueError, "no steady sound"):  # 50 ms on, 50 ms off
            rr.read_take(x * (np.arange(len(x)) // (SR // 20) % 2), SR, plan)
        with self.assertRaisesRegex(ValueError, "cut short"):
            rr.read_take(x[:int((LEAD_MS + 1400) / 1000 * SR)], SR, plan)


PANEL = {**sc.BASE_PANEL, "scale": "ft4", "sg_waveform": "pulse", "fine_cents": -4.6875, "cutoff": 0.5, "sg_mod_on": True,
         "reso_1": 0.3, "temperament_cents": [17.46, -12.5] + [0.0] * 10}
PATCH = {"panels": [copy.deepcopy(PANEL), {**copy.deepcopy(PANEL), "fine_cents": 4.7619}, copy.deepcopy(PANEL)],
         "mixer": {"ch1_on": True, "ch2_on": True, "ch3_on": True, "ch1_volume": 0.7874015748031497}}


class FakeApp:
    """Answers the tools `play` uses, as the app does. `at` maps seconds into the playback to things
    that happen then; `fail` maps a tool to a function called in place of its success, after the tool
    has had its effect; `refuse` maps a tool to a function called before it, so it has none; `later`
    holds (time, what) for things that happen at a time of the fake clock."""

    def __init__(self):
        self.clock, self.calls, self.at, self.fail = 1_000_000.0, [], {}, {}
        self.refuse, self.later = {}, []
        self.length = 5.5  # s, the ladder Play.setUp writes
        self.patch, self.playing, self.control = copy.deepcopy(PATCH), None, True
        self.status_now = {
            "connection": {"state": "connected"}, "demo": False, "held_notes": [], "trajectory": None, "jobs": [],
            "keyboard_notes_seen": {"held": [], "last": None}, "patch_name": "Soft Poly Keys", "rationale": "why",
            "recent_undo": ["Load preset: Soft Poly Keys"], "control": {"lease": None, "last_window_takeover": None},
            "audio_hub": {"inputs": [{"role": "synth", "live": True}]},
        }
        self.mcp, self.sid, self.closed = self, "fake", 0

    def close(self, _sid):
        self.closed += 1

    def now(self):
        return self.clock

    def sleep(self, seconds):
        self.clock += seconds
        due = [what for when, what in self.later if self.clock >= when]
        self.later = [x for x in self.later if self.clock < x[0]]
        for what in due:
            what()
        if self.playing:
            for when in sorted(w for w in self.at if self.clock >= self.playing["began"] + w):
                self.at.pop(when)()
        if self.playing and self.clock >= self.playing["until"]:
            self.playing = None

    def press(self):
        self.status_now["keyboard_notes_seen"]["last"] = {"received_ms": int(self.clock * 1000)}

    def status(self):
        self.calls.append(("get_synth_status_and_patch", {}))
        if "get_synth_status_and_patch" in self.fail:
            self.fail["get_synth_status_and_patch"]()
        st = copy.deepcopy({**self.status_now, "patch": self.patch})
        st["midi_playback"] = {"name": self.playing["name"]} if self.playing else None
        if "control" in st:
            st["control"]["you_hold_it"] = self.control
        return st

    def tool(self, name, args):
        self.calls.append((name, args))
        if name in self.refuse and not args.get("dry_run"):
            self.refuse[name](**args)
        answer = getattr(self, "do_" + name)(**args)
        if name in self.fail and not args.get("dry_run"):
            self.fail[name]()
        return answer

    def do_apply_semantic_patch(self, patch, patch_name, rationale=""):
        for i in (1, 2, 3):
            self.patch["panels"][i - 1].update(patch.get(f"panel_{i}", {}))
        self.patch["mixer"].update(patch["mixer"])
        self.status_now.update(patch_name=patch_name, rationale=rationale)

    def do_play_midi_file(self, path, channel_routing, dry_run=False):
        assert os.path.isabs(path) and channel_routing
        if not dry_run:
            name = os.path.splitext(os.path.basename(path))[0]
            self.playing = {"name": name, "began": self.clock, "until": self.clock + self.length}
        return {"plan": {}}

    def do_stop_trajectory_and_panic(self):
        self.playing = None

    def do_capture_last(self, seconds, save_wav):
        return {"saved_wav": "/recordings/" + save_wav, "live": True}


def broken(what="the app said no"):
    def fail(**_):
        raise RuntimeError(what)
    return fail


def send(number):
    return lambda: os.kill(os.getpid(), number)


class Play(unittest.TestCase):
    def setUp(self):
        self.app = FakeApp()
        self.plan, _ = rl.ladder(["fine", "volume"], [10, 5, 1])
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.kept = os.path.join(self.dir.name, "before.json")

    def play(self):
        return rr.play(self.app, "ladder.mid", "take.wav", self.plan, self.kept, self.app.sleep, self.app.now)

    def tools(self):
        return [n for n, a in self.app.calls if n != "get_synth_status_and_patch" and not a.get("dry_run")]

    def assert_put_back(self):
        self.assertEqual(self.app.patch, PATCH)
        self.assertEqual((self.app.status_now["patch_name"], self.app.status_now["rationale"]), ("Soft Poly Keys", "why"))
        self.assertIsNone(self.app.playing)
        self.assertNotIn("load_preset", self.tools())
        self.assertFalse(os.path.exists(self.kept))

    def test_a_run_saves_the_take_and_puts_the_patch_back(self):
        during = []
        self.app.at[2] = lambda: during.append(copy.deepcopy(self.app.patch))
        self.assertEqual(self.play(), "/recordings/take.wav")
        self.assertEqual(self.tools(), ["apply_semantic_patch", "play_midi_file", "capture_last", "apply_semantic_patch"])
        left = during[0]["panels"][0]
        self.assertEqual((left["scale"], left["sg_waveform"], left["fine_cents"]), ("ft2", "sawtooth", 0.0))
        self.assertEqual((during[0]["mixer"]["ch2_on"], during[0]["mixer"]["ch1_volume"]), (False, 0.5))
        self.assert_put_back()

    def test_nothing_is_sent_while_anybody_may_be_playing(self):
        def last(seconds_ago):
            return {"held": [], "last": {"received_ms": (self.app.clock - seconds_ago) * 1000}}
        lease = {"holder": "MCP session 9"}
        for why, change in {
            "no PS-3300": {"connection": {"state": "disconnected"}},
            "keys held on": {"keyboard_notes_seen": {"held": [60], "last": None}},
            "key was played": {"keyboard_notes_seen": last(300)},
            "held by the app": {"held_notes": [60]},
            "trajectory riser": {"trajectory": {"name": "riser"}},
            "jobs running: run_policy .running": {"jobs": [{"tool": "run_policy", "state": "running"}]},
            "jobs running: run_policy .cancelling": {"jobs": [{"tool": "run_policy", "state": "cancelling"}]},
            "session 9 has control": {"control": {"lease": lease, "last_window_takeover": None}},
            "window was used": {"control": {"lease": None, "last_window_takeover": {"secs_ago": 30, "what": "Undo"}}},
            "app hears nothing": {"audio_hub": {"inputs": []}},
            "hears nothing on its synth": {"audio_hub": {"inputs": [{"role": "synth", "live": False}]}},
            "nothing on its synth input": {"audio_hub": {"inputs": [{"role": "mic", "live": True}]}},
            "PS-3300 connected": {"demo": True},
            "does not say": {"jobs": None},
        }.items():
            with self.subTest(why):
                self.app = FakeApp()
                self.app.control = False
                self.app.status_now.update(change)
                with self.assertRaisesRegex(rr.Refused, why):
                    self.play()
                self.assertEqual(self.tools(), [])
                self.assertFalse(os.path.exists(self.kept))
        with self.subTest("somebody else's MIDI file"):
            self.app = FakeApp()
            self.app.playing = {"name": "their song", "began": self.app.clock, "until": self.app.clock + 60}
            with self.assertRaisesRegex(rr.Refused, "midi_playback their song is playing"):
                self.play()
            self.assertEqual(self.tools(), [])
        for field in ("connection", "demo", "keyboard_notes_seen", "held_notes", "trajectory", "jobs", "control", "audio_hub"):
            with self.subTest(missing=field):
                self.app = FakeApp()
                del self.app.status_now[field]
                with self.assertRaisesRegex(rr.Refused, "does not say"):
                    self.play()
                self.assertEqual(self.tools(), [])

    def test_what_is_long_over_or_our_own_does_not_refuse(self):
        self.app.status_now["keyboard_notes_seen"]["last"] = {"received_ms": (self.app.clock - 700) * 1000}
        self.app.status_now["jobs"] = [{"tool": "measure", "state": s} for s in ("done", "failed", "cancelled", "stopped")]
        self.app.status_now["control"] = {"lease": {"holder": "this session"},
                                          "last_window_takeover": {"secs_ago": 700, "what": "Undo"}}
        self.assertEqual(rr.why_busy(self.app.status(), self.app.clock), [])

    def test_an_earlier_runs_kept_patch_is_never_written_over(self):
        with open(self.kept, "w") as f:
            f.write("the only copy")
        with self.assertRaisesRegex(rr.Refused, "left from a run"):
            self.play()
        self.assertEqual(self.tools(), [])
        with open(self.kept) as f:
            self.assertEqual(f.read(), "the only copy")

    def test_a_change_between_the_two_looks_is_refused(self):
        def turn():
            self.app.patch["panels"][1]["cutoff"] = 0.6

        def load():
            self.app.status_now["recent_undo"] = ["Load preset: Pad", "Load preset: Soft Poly Keys"]
        for change, why in ((turn, "patch changed"), (load, "patch changed"), (self.app.press, "key was played")):
            with self.subTest(change=change.__name__):
                self.app.__init__()
                with self.assertRaisesRegex(rr.Refused, why):
                    rr.play(self.app, "ladder.mid", "take.wav", self.plan, self.kept,
                            lambda s, change=change: (change(), self.app.sleep(s)), self.app.now)
                self.assertEqual(self.tools(), [])

    def test_the_patch_goes_back_on_every_way_out(self):
        def once(tool, then):
            def fail():
                del self.app.fail[tool]
                then()
            return {tool: fail}

        def drop_line():
            raise OSError("timed out")

        def lose_control():
            self.app.control = False

        def hold_a_key():
            self.app.status_now["keyboard_notes_seen"]["held"] = [60]

        def stop():
            self.app.do_stop_trajectory_and_panic()
        ways = {
            "a key held": ({}, {2: hold_a_key}, RuntimeError),
            "control lost after the last look at the playback": ({}, {5.4: lose_control}, RuntimeError),
            "stopped 1.5 s before the end": ({}, {4.0: stop}, RuntimeError),
            "stopped 0.9 s before the end": ({}, {4.6: stop}, RuntimeError),
            "stopped 0.3 s before the end": ({}, {5.2: stop}, RuntimeError),
            "set-up refused": (once("apply_semantic_patch", broken()), {}, RuntimeError),
            "play refused": (once("play_midi_file", broken()), {}, RuntimeError),
            "play timed out": (once("play_midi_file", drop_line), {}, OSError),
            "capture refused": (once("capture_last", broken()), {}, RuntimeError),
            "a key": ({}, {2: lambda: self.app.press()}, RuntimeError),
            "a key at the end": ({}, {5: lambda: self.app.press()}, RuntimeError),
            "control lost": ({}, {2: lose_control}, RuntimeError),
            "stopped elsewhere": ({}, {2: lambda: self.app.do_stop_trajectory_and_panic()}, RuntimeError),
            "Ctrl-C": ({}, {2: send(signal.SIGINT)}, SystemExit),
            "SIGTERM": ({}, {2: send(signal.SIGTERM)}, SystemExit),
            "SIGHUP": ({}, {2: send(signal.SIGHUP)}, SystemExit),
        }
        for name, (fail, at, error) in ways.items():
            with self.subTest(name):
                self.app = FakeApp()
                self.app.fail, self.app.at = dict(fail), dict(at)
                with self.assertRaises(error):
                    self.play()
                self.assertIn("apply_semantic_patch", self.tools())
                self.assertEqual("capture_last" in self.tools(), name == "capture refused")
                self.assert_put_back()

    def test_a_slow_start_does_not_cut_the_take_short(self):
        # The app answers play_midi_file 3 s after it was asked, and starts the ladder only then.
        self.app.refuse["play_midi_file"] = lambda **_: self.app.sleep(3)
        ended = []
        self.app.refuse["capture_last"] = lambda **_: ended.append((self.app.playing, self.app.clock))
        began = self.app.clock + rr.WATCH_S + 3
        self.play()
        self.assertEqual(ended, [(None, began + self.app.length + rr.TAIL_S)])

    def test_a_refused_set_up_changes_nothing_and_leaves_no_file(self):
        # The app refuses every edit while the person runs a policy or records a take in the window.
        # The status does not show either.
        def turn(**_):
            self.app.patch["panels"][1]["cutoff"] = 0.6
            raise RuntimeError("the window wins")
        for refuse, cutoff in ((broken("the window wins"), 0.5), (turn, 0.6)):  # and the person turned a knob
            with self.subTest(cutoff=cutoff):
                self.app = FakeApp()
                self.app.refuse["apply_semantic_patch"] = refuse
                with self.assertRaisesRegex(rr.Refused, "refused the set-up: the window wins"):
                    self.play()
                self.assertEqual(self.tools(), ["apply_semantic_patch"])
                self.assertEqual(self.app.patch["panels"][1]["cutoff"], cutoff)
                self.assertFalse(os.path.exists(self.kept))

    def test_nothing_is_applied_when_the_app_holds_the_patch_already(self):
        # The set-up got no answer and never landed, and the app refuses edits from then on.
        def drop_line(**_):
            self.app.refuse["apply_semantic_patch"] = broken("the window wins")
            raise OSError("timed out")
        self.app.refuse["apply_semantic_patch"] = drop_line
        with self.assertRaisesRegex(OSError, "timed out"):
            self.play()
        self.assertEqual(self.tools(), ["apply_semantic_patch"])
        self.assert_put_back()

    def test_a_call_that_lands_after_its_line_dropped_is_undone(self):
        for tool in ("apply_semantic_patch", "play_midi_file"):
            with self.subTest(tool):
                self.app = FakeApp()

                def drop_line(tool=tool, **args):
                    del self.app.refuse[tool]
                    self.app.later.append((self.app.clock + 0.5, lambda: getattr(self.app, "do_" + tool)(**args)))
                    raise OSError("timed out")
                self.app.refuse[tool] = drop_line
                with self.assertRaises(OSError):
                    self.play()
                self.app.sleep(1)
                self.assert_put_back()

    def test_a_patch_that_cannot_be_kept_is_not_changed(self):
        with mock.patch.object(rr.json, "dump", side_effect=OSError("disk full")), self.assertRaisesRegex(OSError, "disk full"):
            self.play()
        self.assertEqual(self.tools(), [])
        self.assertFalse(os.path.exists(self.kept))

    def test_a_key_pressed_while_the_second_look_is_under_way_stops_the_run(self):
        """The app has built its answer, the key falls, and the answer arrives."""
        real, looks = self.app.status, []

        def status():
            st = real()
            looks.append(st)
            if len(looks) == 2:
                self.app.sleep(0.02)
                self.app.press()
                self.app.sleep(0.02)
            return st
        with mock.patch.object(self.app, "status", status), self.assertRaisesRegex(RuntimeError, "a key was played"):
            self.play()
        self.assertNotIn("capture_last", self.tools())
        self.assert_put_back()

    def test_a_signal_as_the_kept_file_is_made_leaves_no_file(self):
        def made(path, mode):
            f = open(path, mode)
            send(signal.SIGINT)()
            return f
        with mock.patch.object(rr, "open", made, create=True), self.assertRaisesRegex(SystemExit, "SIGINT"):
            self.play()
        self.assertEqual(self.tools(), [])
        self.assertFalse(os.path.exists(self.kept))
        self.assertEqual(self.play(), "/recordings/take.wav")

    def test_signals_get_through_again_when_the_file_cannot_be_made(self):
        for error, raised in ((FileExistsError, rr.Refused), (PermissionError, PermissionError)):
            with self.subTest(error=error.__name__):
                with mock.patch.object(rr, "open", side_effect=error, create=True), self.assertRaises(raised):
                    self.play()
                self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK, ()), set())

    def signal_on_the_way_into_put_back(self):
        """Send a SIGINT each time put_back is entered, before its first line."""
        real = rr.put_back

        def entered(*args):
            send(signal.SIGINT)()
            return real(*args)
        return mock.patch.object(rr, "put_back", entered)

    def test_later_signals_on_the_way_into_the_put_back_are_ignored(self):
        self.app.at[2] = send(signal.SIGINT)
        with self.signal_on_the_way_into_put_back(), self.assertRaisesRegex(SystemExit, "SIGINT"):
            self.play()
        self.assert_put_back()

    def test_a_first_signal_on_the_way_into_the_put_back_does_not_skip_it(self):
        with self.signal_on_the_way_into_put_back(), self.assertRaisesRegex(SystemExit, "SIGINT"):
            self.play()
        self.assertIn("capture_last", self.tools())
        self.assert_put_back()

    def test_a_signal_while_the_patch_goes_back_does_not_lose_the_take(self):
        def second(**args):
            if args["patch_name"] == "Soft Poly Keys":
                send(signal.SIGINT)()
        self.app.refuse["apply_semantic_patch"] = second
        self.assertEqual(self.play(), "/recordings/take.wav")
        self.assertEqual(self.tools().count("apply_semantic_patch"), 2)
        self.assert_put_back()

    def test_a_take_from_a_dead_input_is_not_kept_as_a_result(self):
        self.app.do_capture_last = lambda seconds, save_wav: {"saved_wav": save_wav, "live": False, "warning": "closed"}
        with self.assertRaisesRegex(RuntimeError, "closed"):
            self.play()
        self.assert_put_back()

    def test_a_second_ctrl_c_does_not_cut_the_put_back_short(self):
        self.app.at[2] = send(signal.SIGINT)
        real = self.app.do_stop_trajectory_and_panic
        self.app.do_stop_trajectory_and_panic = lambda: (send(signal.SIGINT)(), real())
        with self.assertRaises(SystemExit):
            self.play()
        self.assert_put_back()

    def test_a_put_back_that_fails_once_is_tried_again(self):
        def fail():
            if len([n for n in self.tools() if n == "apply_semantic_patch"]) == 2:
                self.app.patch["mixer"]["ch1_volume"] = 0.1
                raise RuntimeError("busy")
        self.app.fail["apply_semantic_patch"] = fail
        self.play()
        self.assert_put_back()

    def test_a_put_back_that_cannot_be_done_says_where_the_patch_is(self):
        self.app.at[2] = lambda: self.app.fail.update(apply_semantic_patch=broken("the window took control"))
        real = self.app.do_apply_semantic_patch
        self.app.do_apply_semantic_patch = lambda **a: None if "apply_semantic_patch" in self.app.fail else real(**a)
        with self.assertRaisesRegex(RuntimeError, "NOT PUT BACK .the window took control.*before.json"):
            self.play()
        with open(self.kept) as f:
            self.assertEqual(json.load(f), {"patch_name": "Soft Poly Keys", "rationale": "why", "patch": PATCH})

    def test_a_put_back_the_app_does_not_hold_is_not_called_done(self):
        real = self.app.do_apply_semantic_patch

        def partly(**a):
            real(**a)
            if a["patch_name"] == "Soft Poly Keys":
                self.app.patch["panels"][2]["temperament_cents"] = [0.0] * 12
        self.app.do_apply_semantic_patch = partly
        with self.assertRaisesRegex(RuntimeError, "differ: panels.2.temperament_cents.0, panels.2.temperament_cents.1"):
            self.play()

    def test_somebody_elses_playback_is_not_stopped(self):
        def other():
            self.app.playing = {"name": "their song", "began": self.app.clock, "until": self.app.clock + 60}
        self.app.at[2] = other
        with self.assertRaisesRegex(RuntimeError, "stopped early"):
            self.play()
        self.assertNotIn("stop_trajectory_and_panic", self.tools())
        self.assertEqual((self.app.playing["name"], self.app.patch), ("their song", PATCH))

    def test_a_plan_the_app_refuses_or_cannot_record_changes_nothing(self):
        self.app.do_play_midi_file = lambda **_: {"plan_error": "over the budget"}
        with self.assertRaisesRegex(rr.Refused, "over the budget"):
            self.play()
        self.plan["end_ms"] = 60_000
        with self.assertRaisesRegex(rr.Refused, "keeps 60 s"):
            self.play()
        self.assertEqual(self.tools(), [])


class Command(unittest.TestCase):
    def run_main(self, args, connect):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = rr.main(args, connect)
        return code, out.getvalue(), err.getvalue()

    def test_play_ends_its_session_and_refuses_a_name_in_use(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.object(sc, "recordings_dir", lambda: d), \
                contextlib.redirect_stdout(io.StringIO()):
            mid = os.path.join(d, "l.mid")
            rl.main([mid, "--rungs", "10"])
            app = FakeApp()
            with mock.patch.object(rr, "play", lambda *a: "/recordings/t.wav"):
                self.assertEqual(self.run_main(["play", mid, "t.wav"], lambda: app)[0], 0)
            self.assertEqual(app.closed, 1)
            app.status_now["held_notes"] = [60]
            code, _, err = self.run_main(["play", mid, "t.wav"], lambda: app)
            self.assertEqual((code, app.closed), (1, 2))
            self.assertIn("nothing played or changed: notes held by the app", err)

            def never():
                raise AssertionError("a session was opened")
            open(os.path.join(d, "t.wav"), "w").close()
            for args, why in ((["play", mid, "t.wav"], "exists already"), (["play", mid, "t.mp3"], "end in .wav")):
                code, _, err = self.run_main(args, never)
                self.assertEqual(code, 1)
                self.assertIn(why, err)
            open(os.path.join(d, "l-patch-before.json"), "w").close()
            code, _, err = self.run_main(["play", mid, "new.wav"], never)
            self.assertEqual(code, 1)
            self.assertIn("left from a run", err)

    def test_read_prints_a_line_a_rung(self):
        with tempfile.TemporaryDirectory() as d:
            plan, _ = rl.ladder(["volume"], [10])
            wav, at = os.path.join(d, "t.wav"), os.path.join(d, "p.json")
            sc.write_wav(wav, make_take(plan, {0: {7}})[0], SR)
            with open(at, "w") as f:
                json.dump(plan, f)
            code, out, _ = self.run_main(["read", wav, at], None)
            self.assertEqual((code, out), (0, "volume  every  10 ms: sent  50, heard  48, rest yes\n"))


if __name__ == "__main__":
    unittest.main()
