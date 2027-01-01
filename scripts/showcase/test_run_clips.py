"""Offline tests for the clips chirp_chatter, says_a_sentence, sings_the_rhyme and tap_a_glass, for
play_a_tap, and for run_player, which plays them. No synth and no workstation: a stub answers every call.

    python3 -I scripts/showcase/test_run_clips.py
"""
import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import chirp_chatter  # noqa: E402
import play_a_tap  # noqa: E402
import run_player as rp  # noqa: E402
import says_a_sentence  # noqa: E402
import sings_the_rhyme  # noqa: E402
import tap_a_glass  # noqa: E402

PHRASES = os.path.join(HERE, "..", "..", "crates", "ps3300-core", "src", "phrases")
CLIPS = (chirp_chatter, says_a_sentence, sings_the_rhyme, tap_a_glass)
# A phrase is planned a frame every 10 ms.
FRAME_S = 0.01
REFUSED = ("voice_to_gesture: Use a file in the approved input folder. In Settings > Files and assistants > Input "
           "folder…, review a dedicated folder and choose Allow input folder for this launch.")


def seconds(phrase):
    """How long a phrase that ships with the app is, as the app reads it: its frames."""
    with open(os.path.join(PHRASES, f"{phrase}.phrase.json"), encoding="utf-8") as f:
        frames = json.load(f)["frames"]
    counts = {len(v) for v in frames.values() if isinstance(v, list)}
    assert len(counts) == 1, f"{phrase}: lanes of {counts} frames"
    return counts.pop() * FRAME_S


class Clock:
    """`ctrl_c_at` is when Ctrl-C comes in the middle of a sleep, in seconds from the start."""

    def __init__(self, ctrl_c_at=None):
        self.t = 100.0
        self.ctrl_c_at = None if ctrl_c_at is None else self.t + ctrl_c_at

    def __call__(self):
        return self.t

    def sleep(self, s):
        self.t += max(s, 0.001)
        if self.ctrl_c_at is not None and self.t > self.ctrl_c_at:
            self.t, self.ctrl_c_at = self.ctrl_c_at, None
            raise KeyboardInterrupt


class Stub:
    """A workstation with one job. `at` has what happens to it, as {seconds into the run: what}. `status`
    is what its status says besides. `fails` has the error a tool answers with when it is asked to act."""

    def __init__(self, clock, at=None, kept=(), connected=True, lifts_after_s=0.0, status=None, fails=None):
        self.clock, self.at, self.kept, self.connected = clock, at or {}, set(kept), connected
        self.lifts_after_s, self.status, self.fails = lifts_after_s, status or {}, fails or {}
        self.sent_at = {}
        # When somebody else ended what plays, whether the window has control since, and the folder that
        # capture_last writes its log in.
        self.stopped_at, self.window, self.folder = None, False, None
        self.calls, self.began, self.keys, self.state, self.cancelled, self.trip = [], None, 0, None, None, None
        self.timing = {"late_wakes": 0, "changes_late": 0, "frames_passed_over": 0}

    def names(self):
        """The calls that change something, in order."""
        return [t for t, a in self.calls if t not in ("get_synth_status_and_patch", "get_job") and not a.get("dry_run")]

    def args(self, tool):
        return [a for t, a in self.calls if t == tool and not a.get("dry_run")]

    def fresh(self):
        return self

    def close(self):
        pass

    def keep_alive(self):
        pass

    def pass_time(self):
        for when in sorted(self.at):
            if self.began is not None and self.clock() - self.began >= when:
                what = self.at.pop(when)
                if what == "key":
                    self.keys += 1
                elif what == "ctrl-c":
                    raise KeyboardInterrupt
                elif what in ("guard", "panic", "window"):
                    self.stopped_at = self.began + when
                    self.window = self.window or what == "window"
                    if what == "guard":
                        self.trip = {"at_unix_ms": 5, "level_dbfs": -1.5}
                elif what == "no answer":
                    raise rp.base.ToolError("get_job: no answer")
                else:
                    self.state = what
        if self.cancelled is not None and self.clock() - self.cancelled >= self.lifts_after_s:
            self.state = "cancelled"

    def control(self):
        """As get_synth_status_and_patch has it."""
        taken = {"from": "MCP session 7 (probe)", "what": "CUTOFF knob", "secs_ago": 0} if self.window else None
        lease = None if self.window else {"holder": "MCP session 7 (probe)", "holder_id": 7}
        return {"lease": lease, "you_hold_it": not self.window, "your_session": "MCP session 7 (probe)", "last_window_takeover": taken}

    def send_log(self):
        """The log capture_last writes of the tap: the columns and rows are those of a log read on the
        software synth. The keys come up at the tap's end, or when somebody stopped it."""
        began = self.sent_at["play_trajectory"]
        end = began + tap_a_glass.TAP_S
        cut = self.stopped_at is not None and began < self.stopped_at < end
        up = round(1000 * ((self.stopped_at if cut else end) - began), 3)
        rows = [[n, 9452.5, 3.9, 0.003, "note_on", "90 4F 60", 3, "accepted"] for n in (59, 60, 61)]
        rows += [[n, 9452.5 + up, up, 0.003, "note_off", "80 4F 00", 3, "accepted"] for n in (62, 63, 64)]
        path = os.path.join(self.folder, "synth_glass_sends.json")
        with open(path, "w", encoding="utf-8") as f:
            json.dump({"playback": "Glass tap", "messages": rows, "message_columns": [
                "number", "at_ms", "since_start_ms", "took_ms", "kind", "bytes", "length", "outcome"]}, f)
        return {"path": path}

    def call(self, tool, args):
        self.pass_time()
        self.calls.append((tool, args))
        if not args.get("dry_run"):
            # A glide of the volumes is a play_trajectory as well. "play_trajectory" is the music's alone.
            name = "glide" if rp.cp.is_glide(tool, args) else tool
            self.sent_at[name] = self.clock()
            if name in self.fails:
                raise self.fails[name]
        if tool == "get_synth_status_and_patch":
            return {**self.status, "connection": {"state": "connected" if self.connected else "lost"}, "midi_mode": "multi_channel",
                    "keyboard_notes_seen": {"note_ons": [self.keys] + [0] * 15}, "control": self.control(), "audio_hub": {"last_guard_trip": self.trip}}
        if tool == "run_policy":
            name = args["policy"].get("phrase", {}).get("name")
            if name and name not in self.kept:
                raise rp.base.ToolError(f'run_policy: the policy is not valid: phrase: no phrase named "{name}"')
            if args.get("dry_run"):
                return {"plan": {}}
            self.began, self.state = self.clock(), "running"
            return {"job_id": "job-7"}
        if tool == "update_policy" and self.state != "running":
            raise rp.base.ToolError("update_policy: no running policy has job id job-7")
        if tool == "cancel_job":
            self.cancelled = self.clock()
        if tool == "get_job":
            return {"state": self.state, "reason": "the policy stopped: the window took control" if self.state == "failed" else None,
                    "result": {"content": {"restored": {"between_midi_steps": "exact"}, "timing": self.timing}}}
        if tool == "capture_last":
            # The app gives a log only to a call that asks for one.
            return dict({"saved_wav": "/app/recordings/" + args["save_wav"]}, **({"send_log": self.send_log()} if "send_log" in args else {}))
        if tool == "undo_or_redo" and self.window:
            raise rp.base.ToolError("undo_or_redo: the person at the workstation took control (CUTOFF knob)")
        if tool == "voice_to_gesture":
            if "/allowed/" not in args["wav"] and "/app/recordings/" not in args["wav"]:
                raise rp.base.ToolError(REFUSED)
            self.kept |= {f"{args['play_from_a_key']['name']} {way}" for way in ("struck", "woven")}
        return {}


ALL_KEPT = ("Black cat", "Row your boat", "Synth glass struck", "Synth glass woven")
# What somebody else may have on when a clip starts.
OTHERS = (
    {"jobs": [{"job_id": "job-3", "tool": "run_policy", "state": "running"}]},
    {"jobs": [{"job_id": "job-3", "tool": "measure_notes", "state": "cancelling"}]},
    {"trajectory": {"name": "Theirs"}},
    {"midi_playback": {"name": "Theirs"}},
)


def no(tool):
    """The app's refusal of a call."""
    return rp.base.ToolError(f"{tool}: the person at the workstation is running chirp. Nothing was started")


def lost(tool):
    """A call whose answer got lost, as HttpClient raises it."""
    e = rp.base.ToolError(f"{tool}: no answer from the server: timed out")
    e.__cause__ = TimeoutError("timed out")
    return e


def played(mod, record=None, **stub):
    """Play the clip of `mod` on a stub. The stub, what was printed, and the error or None."""
    clock = Clock()
    s, out, error = Stub(clock, kept=ALL_KEPT, **stub), io.StringIO(), None
    try:
        rp.play(s, mod.clip(), record, clock=clock, sleep=clock.sleep, out=out)
    except (Exception, KeyboardInterrupt) as e:
        error = e
    return s, out.getvalue(), error


class Plan(unittest.TestCase):
    def test_each_clip_is_ten_seconds_and_starts_at_once(self):
        for mod in CLIPS:
            c = mod.clip()
            self.assertEqual((mod.LENGTH_S, c.ends_at), (10.0, 10.0), c.name)
            self.assertEqual((c.calls[0].at, c.calls[0].tool), (0.0, "run_policy"), c.name)
            times = [call.at for call in c.calls]
            self.assertEqual(times, sorted(set(times)), c.name)
            self.assertLess(times[-1], c.ends_at, c.name)

    def test_the_run_outlasts_the_clip(self):
        # A run that ended by itself first would read as one that was stopped.
        for mod in CLIPS:
            self.assertGreater(rp.seconds_of_run(mod.clip()), mod.LENGTH_S)
            s, _, error = played(mod)
            self.assertIsNone(error)
            self.assertEqual([a["duration_s"] for a in s.args("run_policy")], [13.0])

    def test_no_clip_plays_a_file_or_opens_the_microphone(self):
        for mod in CLIPS:
            for c in mod.clip().calls:
                self.assertIn(c.tool, ("run_policy", "update_policy"))
                self.assertNotIn("voice_", json.dumps(c.args))

    def test_the_second_call_names_the_job_of_the_first(self):
        for mod in CLIPS:
            for c in mod.clip().calls[1:]:
                self.assertEqual(c.args["job_id"], "$job")


class ChirpChatter(unittest.TestCase):
    def test_it_goes_from_calm_to_wild(self):
        cs = chirp_chatter.CREATURES
        self.assertTrue(all(a.calm < a.wild <= b.calm for a, b in zip(cs, cs[1:])))
        self.assertLessEqual(cs[0].calm, 0.1)
        self.assertEqual(cs[-1].wild, 1.0)

    def test_the_policy_of_each_key_takes_its_energy_from_the_time(self):
        # Read from the calls that are sent. Without energy_input the keys would set the energy.
        for call, c in zip(chirp_chatter.clip().calls, chirp_chatter.CREATURES, strict=True):
            energy = call.args["policy"]["character"].get("energy_input")
            self.assertIsNotNone(energy, c.what)
            self.assertEqual(energy["input"], "time_s")
            a, b = energy["from"]
            at = [(t - a) / (b - a) for t in (c.at, c.ends)]
            self.assertAlmostEqual(at[0], c.calm, places=3)
            self.assertAlmostEqual(at[1], c.wild, places=3)

    def test_every_policy_lays_chirps_sound_and_keeps_the_other_panels_silent(self):
        for call in chirp_chatter.clip().calls:
            spec = call.args["policy"]
            left, mixer = spec["setup"]["panel_1"], spec["setup"]["mixer"]
            self.assertEqual((left["sg_waveform"], left["scale"], left["cutoff"], left["sg_mod_on"]), ("triangle", "ft2", 0.6, True))
            self.assertEqual((left["em_attack"], left["em_sustain"]), (0.0, 1.0), "a held key sounds at once and does not die away")
            self.assertEqual([mixer[f"ch{i}_volume"] for i in (1, 2, 3)], [0.0, 0.0, 0.0])
            rest, = spec["rules"]
            self.assertEqual(rest["target"], {"field": "ch_volume", "panels": [2, 3]})
            self.assertEqual(rest["map"]["to"], [0, 0])

    def test_each_key_goes_down_after_its_swap_and_starts_a_phrase(self):
        # A phrase starts when a switch goes on. Under an old name, or one that is on at the swap, it would not.
        calls, names = chirp_chatter.clip().calls, set()
        for call, c in zip(calls, chirp_chatter.CREATURES):
            switch, = call.args["policy"]["switches"]
            self.assertEqual(switch["notes"], {"panel": 1, "keys": [c.key]})
            self.assertEqual(switch["on_at"], c.at, "the key goes down when its energy starts")
            self.assertTrue(48 <= c.key <= 96)
            self.assertNotIn(switch["id"], names)
            names.add(switch["id"])
            self.assertEqual(call.args["policy"]["character"]["when"], {"switch": switch["id"], "on": True}, "it talks while the key is down")
            if c.at:
                self.assertGreater(switch["off_at"], call.at + 0.1)

    def test_stage_shows_it_as_chirp(self):
        for call in chirp_chatter.clip().calls:
            self.assertEqual(call.args["policy"]["name"], "chirp")
            self.assertEqual(call.args["policy"]["character"]["name"], "chirp")


class SaysASentence(unittest.TestCase):
    def test_each_saying_ends_before_the_next(self):
        long = seconds(says_a_sentence.PHRASE)
        at = [s[0] for s in says_a_sentence.SAYINGS] + [says_a_sentence.LENGTH_S]
        for a, b in zip(at, at[1:]):
            self.assertGreater(b - a, long + 0.3)

    def test_it_says_it_again_each_time_and_ends_as_it_began(self):
        first, *rest = says_a_sentence.clip().calls
        now = {"pitch": 1.0, "tract": 1.0}
        self.assertEqual(first.args["policy"]["phrase"]["set"], {"say": True})
        for c in rest:
            self.assertTrue(c.args["phrase"]["say"])
            now.update({k: v for k, v in c.args["phrase"].items() if k != "say"})
            self.assertTrue(0.85 <= now["tract"] <= 1.1, "the words hold")
        self.assertEqual(now, {"pitch": 1.0, "tract": 1.0})


class SingsTheRhyme(unittest.TestCase):
    def test_the_whole_rhyme_fits_the_ten_seconds(self):
        long = seconds(sings_the_rhyme.PHRASE) / sings_the_rhyme.SPEED
        self.assertTrue(9.0 <= long <= sings_the_rhyme.LENGTH_S, f"{long:.2f} s")

    def test_it_sings_by_itself(self):
        call, = sings_the_rhyme.clip().calls
        self.assertEqual(call.args["policy"]["phrase"], {"name": "Row your boat", "set": {"say": True, "speed": 1.08}})


class TapAGlass(unittest.TestCase):
    def test_every_note_is_struck_and_keeps_its_pitch_until_the_next(self):
        calls = tap_a_glass.clip().calls
        for c, until in zip(calls, [c.at for c in calls[1:]] + [tap_a_glass.LENGTH_S]):
            lanes = c.args["policy"]["gesture"]["expression"]
            pitch = lanes["lanes"]["pitch_st"]
            self.assertGreaterEqual((len(pitch) - 1) * lanes["frame_s"], until - c.at, c.what)
            self.assertLessEqual(max(map(abs, pitch)), 7.9, "what the tuning can reach")
            say = c.args.get("phrase") or c.args["policy"]["phrase"]["set"]
            self.assertTrue(say["say"], c.what)

    def test_each_tap_is_over_before_the_next(self):
        # It rings for about 0.5 s. At that spacing a key was sometimes still down when the next tap came.
        at = [at for at, _ in tap_a_glass.TUNE] + [tap_a_glass.WOVEN_AT_S]
        self.assertGreaterEqual(min(b - a for a, b in zip(at, at[1:])), 0.6)

    def test_the_tap_comes_first_at_its_own_pitch_and_the_last_rises(self):
        calls = tap_a_glass.clip("My glass").calls
        self.assertEqual(calls[0].args["policy"]["gesture"]["expression"]["lanes"]["pitch_st"], [0, 0])
        self.assertEqual(calls[-1].args["policy"]["phrase"]["name"], "My glass woven")
        st = calls[-1].args["policy"]["gesture"]["expression"]["lanes"]["pitch_st"]
        self.assertEqual(st, sorted(st))

    # What goes out before the tap: the volumes down, its sound, the volumes up.
    LAID = ["play_trajectory", "apply_semantic_patch", "play_trajectory"]
    STRUCK = tap_a_glass.TAP_AT_S

    def make(self, at=None, ctrl_c_at=None, **stub):
        """Learn the tap. `at` counts from the first call, and the tap is struck at STRUCK."""
        clock = Clock(ctrl_c_at)
        s, out = Stub(clock, **stub), io.StringIO()
        s.began, s.at = clock(), at or {}
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        s.folder = folder.name
        try:
            tap_a_glass.make(s, "Synth glass", clock=clock, sleep=clock.sleep, out=out)
        except (Exception, KeyboardInterrupt) as e:
            return s, out.getvalue(), e
        return s, out.getvalue(), None

    def test_the_tap_is_the_synths_own_and_your_sound_is_back_before_the_fit(self):
        s, out, error = self.make()
        self.assertIsNone(error)
        self.assertEqual(s.names(), self.LAID + ["play_trajectory", "capture_last", "undo_or_redo", "voice_to_gesture"])
        self.assertEqual(s.args("undo_or_redo"), [{"direction": "restore"}])
        self.assertEqual(s.args("voice_to_gesture"), [{"wav": "/app/recordings/showcase/synth_glass.wav",
                                                       "play_from_a_key": {"name": "Synth glass", "texture": "breath"}}])

    def test_what_is_kept_of_the_tap_is_all_of_it_and_nothing_before_its_sound(self):
        s, _, _ = self.make()
        begins = s.sent_at["capture_last"] - s.args("capture_last")[0]["seconds"]
        self.assertLessEqual(begins, s.sent_at["play_trajectory"])
        # On the synth the thump of a sound that went in at once lasted up to 0.41 s, and what was kept used to
        # begin 0.3 s after it. Seen failing with the tap struck at 0.5 s and at 1.5 s.
        self.assertGreater(begins, s.sent_at["apply_semantic_patch"] + 0.41)
        self.assertGreater(begins, s.sent_at["glide"] + rp.cp.GLIDE_S + 0.41, "the volumes are up, and have been")

    def test_a_name_is_kept_only_once_the_tap_was_fitted(self):
        s, _, _ = self.make()
        self.assertTrue(tap_a_glass.is_kept(s, "Synth glass"))
        self.assertFalse(tap_a_glass.is_kept(s, "My glass"))

    def dry(self, kept):
        """`--dry-run` on a stub that has the sounds `kept`. The stub and what was printed."""
        s, out = Stub(Clock(), kept=kept), io.StringIO()
        with mock.patch.object(rp.base, "HttpClient", lambda: s), contextlib.redirect_stdout(out):
            tap_a_glass.main(["--dry-run"])
        return s, out.getvalue()

    def test_a_dry_run_before_the_tap_is_kept_asks_about_the_tap_and_plays_nothing(self):
        # Seen failing with dry_run=True taken out of main(): the tap was played and the sound was changed.
        s, out = self.dry(kept=())
        self.assertEqual(s.names(), [])
        self.assertEqual([c for c in s.calls if c[0] != "run_policy"],
                         [(c.tool, dict(c.args, dry_run=True)) for c in tap_a_glass.tap_calls()])
        self.assertIn("nothing is kept under Synth glass yet. The tap is accepted", out)

    def test_a_dry_run_once_the_tap_is_kept_asks_about_the_ten_seconds(self):
        # Seen failing with the tap's calls asked about whether it is kept or not.
        s, out = self.dry(kept=ALL_KEPT)
        self.assertEqual(s.names(), [])
        self.assertEqual({t for t, _ in s.calls}, {"run_policy"})
        self.assertNotIn("nothing is kept", out)

    def test_an_error_that_is_not_about_the_name_does_not_read_as_not_kept(self):
        # Read as "not kept", it would have the tap made again.
        class Gone:
            def call(self, tool, args):
                raise lost(tool)
        with self.assertRaisesRegex(rp.base.ToolError, "no answer"):
            tap_a_glass.is_kept(Gone(), "Synth glass")

    def test_a_tap_that_cannot_start_stops_nobody(self):
        for stub, sent in [({"connected": False}, [])] + [({"status": other}, []) for other in OTHERS] + [
                ({"fails": {"glide": no("play_trajectory")}}, self.LAID[:1]),
                ({"fails": {"apply_semantic_patch": no("apply_semantic_patch")}}, self.LAID[:2] + ["undo_or_redo"]),
                ({"fails": {"play_trajectory": no("play_trajectory")}}, self.LAID + ["play_trajectory", "undo_or_redo"])]:
            s, _, error = self.make(**stub)
            self.assertIsInstance(error, rp.base.ToolError)
            self.assertEqual(s.names(), sent, stub)

    def test_a_tap_whose_answer_got_lost_is_stopped(self):
        s, _, _ = self.make(fails={"play_trajectory": lost("play_trajectory")})
        self.assertEqual(s.names()[-2:], ["stop_trajectory_and_panic", "undo_or_redo"])

    def test_a_tap_cut_short_is_not_kept_and_your_sound_is_back(self):
        for what, kind, said in (("key", rp.KeyPressed, "a key was pressed"), ("ctrl-c", KeyboardInterrupt, "Ctrl-C")):
            s, out, error = self.make({self.STRUCK + 0.3: what})
            self.assertIsInstance(error, kind)
            self.assertIn(said, out)
            self.assertEqual(s.names()[-2:], ["stop_trajectory_and_panic", "undo_or_redo"])
            self.assertNotIn("voice_to_gesture", s.names())

    def test_ctrl_c_before_the_tap_brings_the_sound_back_and_sends_no_panic(self):
        # Nothing of ours sounds yet. Seen failing with a glide counted as the tap: a PANIC went out.
        s, out, error = self.make(ctrl_c_at=1.0)
        self.assertIsInstance(error, KeyboardInterrupt)
        self.assertEqual(s.names(), self.LAID + ["undo_or_redo"])
        self.assertIn("your sound is back\n", out)
        self.assertGreaterEqual(s.sent_at["undo_or_redo"], s.sent_at["glide"] + rp.cp.GLIDE_S)

    def cut(self, how, at=STRUCK + 0.15):
        """The tap is struck at STRUCK. By default somebody ends it 0.15 s later."""
        s, out, error = self.make({at: how})
        self.assertIsInstance(error, tap_a_glass.TapCut, how)
        self.assertIn("control lost during the tap", str(error))
        self.assertIn(str(error), out)
        self.assertNotIn("voice_to_gesture", s.names())
        self.assertFalse(tap_a_glass.is_kept(s, "Synth glass"))
        self.assertNotIn("stop_trajectory_and_panic", s.names(), "a person may be playing by now")
        self.assertIn("undo_or_redo", s.names())
        return s, out, str(error)

    def test_a_tap_that_panic_cuts_is_not_kept(self):
        # The second is 0.05 s before its end.
        for at in (self.STRUCK + 0.15, self.STRUCK + tap_a_glass.TAP_S - 0.05):
            _, out, error = self.cut("panic", at)
            self.assertIn("PANIC came from the window or another session", error)
            self.assertIn("your sound is back\n", out)

    def test_a_tap_that_the_window_takes_over_is_not_kept(self):
        s, out, error = self.cut("window")
        self.assertIn("the window took control (CUTOFF knob)", error)
        self.assertNotIn("capture_last", s.names(), "what the window plays is not recorded")
        self.assertIn("your sound is not back yet", out)

    def test_a_tap_that_the_level_guard_stops_is_not_kept(self):
        _, out, error = self.cut("guard")
        self.assertIn("the level guard stopped it at -1.5 dBFS", error)
        self.assertIn("your sound is back\n", out)

    def test_a_guard_stop_from_before_the_tap_is_not_the_taps(self):
        s, _, error = self.make({-1.0: "guard"})
        self.assertEqual(s.trip["level_dbfs"], -1.5)
        self.assertIsNone(error)

    def test_ctrl_c_after_the_window_took_control_sends_no_panic(self):
        s, _, error = self.make({self.STRUCK + 0.15: "window", self.STRUCK + 0.3: "ctrl-c"})
        self.assertIsInstance(error, KeyboardInterrupt)
        self.assertEqual(s.names(), self.LAID + ["play_trajectory", "undo_or_redo"])

    def log_with(self, change):
        """The log of a whole tap, with `change` made to it."""
        s, _, _ = self.make()
        log = s.send_log()
        with open(log["path"], encoding="utf-8") as f:
            sent = json.load(f)
        change(sent)
        with open(log["path"], "w", encoding="utf-8") as f:
            json.dump(sent, f)
        return {"send_log": log}

    def test_a_tap_whose_keys_are_still_down_is_not_called_cut(self):
        with self.assertRaisesRegex(rp.base.ToolError, "had not ended"):
            tap_a_glass.played_to_its_end(self.log_with(lambda sent: sent["messages"].pop()))

    def test_the_log_of_something_else_is_not_read_as_the_taps(self):
        with self.assertRaisesRegex(rp.base.ToolError, "was not used"):
            tap_a_glass.played_to_its_end(self.log_with(lambda sent: sent.update(playback="Theirs")))

    def test_one_key_that_came_up_early_is_enough_to_call_it_cut(self):
        def early(sent):
            sent["messages"][-1][2] = 400.0
        self.assertTrue(tap_a_glass.played_to_its_end(self.log_with(lambda sent: None)))
        self.assertFalse(tap_a_glass.played_to_its_end(self.log_with(early)))

    def test_a_tap_the_app_has_no_log_of_is_not_kept(self):
        s, _, _ = self.make()
        for kept in ({"send_log_refused": "the disk is full"}, {"send_log": {"path": os.path.join(s.folder, "gone.json")}}):
            with self.assertRaises(rp.base.ToolError):
                tap_a_glass.played_to_its_end(kept)


class PlayATap(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.taps = {}
        for name in ("allowed", "other"):
            os.mkdir(os.path.join(folder.name, name))
            self.taps[name] = os.path.join(folder.name, name, "tap.wav")
            with open(self.taps[name], "wb"):
                pass

    def test_a_folder_that_is_not_allowed_is_one_plain_sentence(self):
        s = Stub(Clock())
        with self.assertRaises(rp.base.ToolError) as e:
            play_a_tap.learn(s, self.taps["other"], "My glass", io.StringIO())
        self.assertEqual(str(e.exception), play_a_tap.NOT_ALLOWED)
        self.assertEqual(s.names(), ["voice_to_gesture"], "and nothing else was tried")

    def test_nothing_is_read_while_the_synth_is_not_there(self):
        s = Stub(Clock(), connected=False)
        with self.assertRaisesRegex(rp.base.ToolError, "not connected"):
            play_a_tap.learn(s, self.taps["allowed"], "My glass", io.StringIO())
        self.assertEqual(s.names(), [])

    def test_a_folder_that_is_allowed_gives_the_sounds_of_the_clip(self):
        s = Stub(Clock())
        play_a_tap.learn(s, self.taps["allowed"], "My glass", io.StringIO())
        self.assertTrue(tap_a_glass.is_kept(s, "My glass"))

    def test_a_file_that_is_not_there_is_not_called_a_folder_to_allow(self):
        s = Stub(Clock())
        with self.assertRaises(rp.base.ToolError) as e:
            play_a_tap.learn(s, self.taps["allowed"] + ".gone", "My glass", io.StringIO())
        self.assertIn("There is no file", str(e.exception))
        self.assertEqual(s.names(), [])

    def test_the_sentence_has_the_names_the_window_has(self):
        with open(os.path.join(HERE, "..", "..", "crates", "ps3300-app", "src", "app", "settings_ui.rs"), encoding="utf-8") as f:
            window = f.read()
        for name in ("Files and assistants", "Input folder…", "Allow input folder"):
            self.assertIn(name, play_a_tap.NOT_ALLOWED)
            self.assertIn(name, " ".join(play_a_tap.__doc__.split()))
            self.assertIn(f'"{name}"', window)

    def test_the_stub_refuses_in_the_app_s_words(self):
        with open(os.path.join(HERE, "..", "..", "crates", "ps3300-mcp", "src", "input_files.rs"), encoding="utf-8") as f:
            self.assertIn(f'"{REFUSED.removeprefix("voice_to_gesture: ")}"', f.read())


class Endings(unittest.TestCase):
    def test_done_puts_back_what_the_run_moved_and_sends_no_panic(self):
        for mod in CLIPS:
            s, out, error = played(mod, record="take")
            self.assertIsNone(error)
            self.assertEqual(s.names(), ["record_session"] + [c.tool for c in mod.clip().calls] + ["cancel_job", "record_session"])
            self.assertEqual([a["action"] for a in s.args("record_session")], ["start", "stop"])
            self.assertIs(s.args("record_session")[0]["include_mic"], False)
            self.assertGreaterEqual(s.cancelled - s.began, 10.0)
            self.assertIn("what the run moved is back (exact)", out)

    def test_a_key_pressed_on_the_synth_cancels_the_run_and_waits_for_the_sound(self):
        s, out, error = played(says_a_sentence, record="take", at={3.1: "key"}, lifts_after_s=20.0)
        self.assertIsInstance(error, rp.KeyPressed)
        self.assertLess(s.cancelled - s.began, 3.1 + 0.6)
        self.assertEqual(s.names()[-2:], ["cancel_job", "record_session"])
        self.assertNotIn("stop_trajectory_and_panic", s.names())
        self.assertIn("is back (exact)", out)

    def test_control_lost_sends_no_panic_and_says_why(self):
        # A look finds it, but for 2.45 s: there the call at 2.5 s does, which the app refuses. The rhyme has
        # no second call, and at 9.9 s only the look at the end is left.
        for mod, when in ((says_a_sentence, 3.1), (says_a_sentence, 2.45), (sings_the_rhyme, 3.1), (sings_the_rhyme, 9.9)):
            s, out, error = played(mod, record="take", at={when: "failed"})
            self.assertIsInstance(error, rp.RunEnded)
            self.assertLess(s.clock() - s.began, when + 0.6, "found within about half a second")
            self.assertEqual(len(s.args("update_policy")), 1 if mod is says_a_sentence else 0)
            self.assertIn("the window took control", str(error))
            self.assertIn("the window took control", out)
            self.assertNotIn("stop_trajectory_and_panic", s.names())
            self.assertNotIn("cancel_job", s.names())
            self.assertEqual(s.args("record_session")[-1], {"action": "stop"})

    def test_nothing_starts_while_something_else_plays_and_that_goes_on(self):
        for mod in CLIPS:
            for other in OTHERS:
                s, _, error = played(mod, record="take", status=other)
                self.assertIn("is playing, so the clip was not started", str(error))
                self.assertEqual(s.names(), [], other)

    def test_a_job_that_makes_no_sound_or_is_over_is_in_nobodys_way(self):
        s, _, error = played(says_a_sentence, status={"jobs": [
            {"job_id": "job-3", "tool": "voice_to_gesture", "state": "running"},
            {"job_id": "job-4", "tool": "run_policy", "state": "done"}], "trajectory": None, "midi_playback": None})
        self.assertIsNone(error)
        self.assertEqual(len(s.args("run_policy")), 1)

    def test_a_start_the_app_refuses_sends_no_panic(self):
        # What the check before the start cannot see: a Stage mode or a run that came on since.
        for mod in CLIPS:
            s, out, error = played(mod, record="take", fails={"run_policy": no("run_policy")})
            self.assertIn("is running chirp", str(error))
            self.assertIn("is running chirp", out)
            self.assertEqual(s.names(), ["record_session", "run_policy", "record_session"])
            self.assertEqual(s.args("record_session")[-1], {"action": "stop"})

    def test_a_recording_the_app_refuses_is_not_stopped(self):
        # It would be somebody else's that is stopped.
        s, _, error = played(says_a_sentence, record="take", fails={"record_session": no("record_session")})
        self.assertIsInstance(error, rp.base.ToolError)
        self.assertEqual(s.names(), ["record_session"])

    def test_a_start_whose_answer_got_lost_ends_in_panic(self):
        s, _, error = played(says_a_sentence, record="take", fails={"run_policy": lost("run_policy")})
        self.assertIn("no answer", str(error))
        self.assertEqual(s.names(), ["record_session", "run_policy", "stop_trajectory_and_panic", "record_session"])

    def test_the_client_tells_a_refusal_from_a_lost_answer(self):
        def answer(result):
            class Mcp:
                TOOL_TIMEOUT_S = 1.0

                def call(self, sid, tool, args, timeout=None):
                    if isinstance(result, Exception):
                        raise result
                    return result
            client = object.__new__(rp.base.HttpClient)
            client._mcp, client._sid = Mcp(), "sid"
            with self.assertRaises(rp.base.ToolError) as e:
                client.call("run_policy", {})
            return rp.cp.refused(e.exception)
        self.assertTrue(answer({"result": {"isError": True, "content": [{"type": "text", "text": "Mute Call first"}]}}))
        for gone in (TimeoutError("timed out"), ValueError("bad JSON"), None, {"error": {"message": "internal"}}):
            self.assertFalse(answer(gone), gone)
        # The server answers 404 before any tool runs. HttpClient raises that from the 404 too.
        gone = rp.base.SessionLost("run_policy: the server answered 404")
        gone.__cause__ = OSError("404")
        self.assertTrue(rp.cp.refused(gone))
        self.assertFalse(rp.cp.refused(KeyboardInterrupt()))

    def test_any_other_error_and_ctrl_c_end_in_panic(self):
        for what in ("ctrl-c", "no answer"):
            s, out, error = played(says_a_sentence, record="take", at={3.1: what})
            self.assertIsNotNone(error)
            self.assertEqual(s.names()[-2:], ["stop_trajectory_and_panic", "record_session"], what)
            self.assertNotIn("stopped: \n", out)

    def test_a_run_that_will_not_end_ends_in_panic(self):
        s, _, error = played(says_a_sentence, lifts_after_s=100.0)
        self.assertIn("has not ended", str(error))
        self.assertEqual(s.names()[-1], "stop_trajectory_and_panic")

    def test_a_guard_stop_is_an_error(self):
        _, _, error = played(chirp_chatter, at={9.0: "guard"})
        self.assertIn("-1.5 dBFS", str(error))

    def test_a_guard_stop_from_before_the_clip_is_not_the_clips(self):
        clock = Clock()
        s = Stub(clock, kept=ALL_KEPT)
        s.trip = {"at_unix_ms": 4, "level_dbfs": -2.0}
        rp.play(s, chirp_chatter.clip(), clock=clock, sleep=clock.sleep, out=io.StringIO())
        self.assertEqual(s.names()[-1], "cancel_job")

    def test_a_late_take_is_said(self):
        clock = Clock()
        s, out = Stub(clock, kept=ALL_KEPT), io.StringIO()
        s.timing["late_wakes"] = 2
        rp.play(s, says_a_sentence.clip(), clock=clock, sleep=clock.sleep, out=out)
        self.assertIn("play it again: {'late_wakes': 2}", out.getvalue())

    def test_nothing_is_played_when_a_sentence_is_not_there_or_the_synth_is_not(self):
        clock = Clock()
        for s in (Stub(clock), Stub(clock, connected=False, kept=ALL_KEPT)):
            with self.assertRaises(rp.base.ToolError):
                rp.play(s, tap_a_glass.clip(), "take", clock=clock, sleep=clock.sleep, out=io.StringIO())
            self.assertEqual(s.names(), [])

    def test_a_dry_run_checks_every_policy_and_plays_nothing(self):
        for mod in CLIPS:
            s, c = Stub(Clock(), kept=ALL_KEPT), mod.clip()
            answers = rp.dry_run(s, c, io.StringIO())
            self.assertEqual(len(answers), sum("policy" in call.args for call in c.calls))
            self.assertEqual(s.names(), [])

    def test_print_connects_to_nothing(self):
        def no_client():
            raise AssertionError("it connected")
        real, rp.base.HttpClient = rp.base.HttpClient, no_client
        try:
            for show in (lambda: rp.main(chirp_chatter.clip(), ["--print"]), lambda: tap_a_glass.main(["--print"])):
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    show()
                self.assertEqual(json.loads(out.getvalue())[0]["tool"], "run_policy")
        finally:
            rp.base.HttpClient = real


if __name__ == "__main__":
    unittest.main(verbosity=1)
