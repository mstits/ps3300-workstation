"""Offline tests for the clips panel_moves, swelling_chord, cloud_lands and chords_in_tune, and for
clip_player, which plays them. No synth and no workstation: a stub records every call.

    python3 -I scripts/showcase/test_panel_clips.py
"""
import io
import json
import os
import re
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import ask_watch_undo  # noqa: E402
import chirp_chatter  # noqa: E402
import chords_in_tune  # noqa: E402
import clip_player as cp  # noqa: E402
import cloud_lands  # noqa: E402
import loop_layers  # noqa: E402
import panel_moves  # noqa: E402
import says_a_sentence  # noqa: E402
import sings_the_rhyme  # noqa: E402
import swelling_chord  # noqa: E402
import tap_a_glass  # noqa: E402
import voice_chords  # noqa: E402
import vowel_round  # noqa: E402

CLIPS = (panel_moves, swelling_chord, cloud_lands, chords_in_tune)
# Every clip script of the folder, in the order of the clips.
TWELVE = (panel_moves, swelling_chord, cloud_lands, chirp_chatter, says_a_sentence, sings_the_rhyme, vowel_round, voice_chords,
          tap_a_glass, loop_layers, ask_watch_undo, chords_in_tune)


def held(gesture):
    """(panel or None, start_s, end_s, key) of every note of a gesture, from its events."""
    length = gesture["duration_ms"] / 1000.0
    down, out = {}, []
    for e in gesture["audition_notes"]:
        t = e["time_norm"] * length
        for k in e["notes"]:
            at = (e.get("panel"), k)
            if e["action"] == "hold":
                assert at not in down, f"{at} is struck again at {t:.2f} s while it is held"
                down[at] = t
            else:
                out.append((at[0], down.pop(at), t, k))
    return out + [(p, t, length, k) for (p, k), t in down.items()]


def moved(gesture):
    """The controls that change between each keyframe and the one before, as sets of names."""
    def flat(patch):
        out = {}
        for part, cell in patch.items():
            for name, v in cell.items():
                for i, x in enumerate(v if isinstance(v, list) else [v]):
                    out[(part, name, i)] = x
        return out
    frames = [flat(k["patch_target"]) for k in gesture["keyframes"]]
    return [{name for name in b if b[name] != a[name]} for a, b in zip(frames, frames[1:])]


class Music(unittest.TestCase):
    def gestures(self):
        return {"panel_moves": panel_moves.trajectory(), "swelling_chord": swelling_chord.trajectory(),
                "chords_in_tune": chords_in_tune.score()}

    def test_each_clip_is_ten_seconds_on_the_keyboard(self):
        for name, g in self.gestures().items():
            self.assertTrue(9.5 <= g["duration_ms"] / 1000.0 <= 12.0, name)
            notes = held(g)
            self.assertAlmostEqual(min(n[1] for n in notes), 0.0, msg=f"{name} sounds at once")
            self.assertTrue(all(48 <= n[3] <= 96 for n in notes), f"{name}: C3 to C7")
        s = cloud_lands.swarm()
        self.assertEqual(s["legs"] * s["leg_ms"], 10000)

    def test_the_panels_enter_one_after_another(self):
        for name in ("panel_moves", "swelling_chord"):
            notes = held(self.gestures()[name])
            first = [min(n[1] for n in notes if n[0] == p) for p in (1, 2, 3)]
            self.assertTrue(first[0] < first[1] < first[2], f"{name}: {first}")

    def test_no_filter_and_resonator_are_hot_together(self):
        # Over 0.75 on both, the speaker saver turns the panel down in the middle of the music.
        for mod in CLIPS:
            for c in mod.clip().calls:
                patches = [c.args.get("patch", {})] + [k["patch_target"] for k in c.args.get("trajectory", {}).get("keyframes", [])]
                for cell in (p[name] for p in patches for name in cp.PANELS if name in p):
                    self.assertFalse(cell.get("peak", 0) > 0.75 and cell.get("reso_intensity", 0) > 0.75)


class PanelMoves(unittest.TestCase):
    def test_every_control_that_sounds_moves(self):
        steps = moved(panel_moves.trajectory())
        whole = set().union(*steps)
        for p in cp.PANELS:
            names = {n for part, n, _ in whole if part == p}
            still = set(cp.REST_PANEL) - names
            self.assertEqual(still, {"sg_mod_ext", "cutoff_mod_ext"}, f"{p}: only the knobs of the empty jacks stay")
            self.assertEqual(sum(1 for part, n, _ in whole if part == p and n == "temperament_cents"), 12, p)

    def test_something_moves_in_every_eighth(self):
        steps = moved(panel_moves.trajectory())
        self.assertGreaterEqual(min(len(s) for s in steps), 12, [len(s) for s in steps])

    def test_a_tuning_knob_swings_wide_only_while_its_note_is_silent(self):
        g = panel_moves.trajectory()
        notes, wide = held(g), 0
        for k in g["keyframes"]:
            t = k["time_norm"] * g["duration_ms"] / 1000.0
            for p, name in enumerate(cp.PANELS, 1):
                for pc, cents in enumerate(k["patch_target"][name]["temperament_cents"]):
                    # The knob travels to the next keyframe and from the last, an eighth each way.
                    near = [n for n in notes if n[0] == p and n[3] % 12 == pc
                            and n[1] < t + panel_moves.EIGHTH_S - 1e-3 and n[2] > t - panel_moves.EIGHTH_S + 1e-3]
                    if near:
                        self.assertLessEqual(abs(cents), 4.0, f"{name} {cp.PITCH[pc]} at {t:.2f} s sounds")
                    wide += abs(cents) > 20.0
        self.assertGreater(wide, 100, "and the silent ones do swing")

    def test_the_tuning_knobs_move_around_the_calibration(self):
        # Seen failing with "$tuned" taken out of clip(): the gesture then set the knobs around zero, over the
        # calibration, as in the first take on the synth.
        stub, clock = Stub(), Clock()
        cp.play(stub, panel_moves.clip(), clock=clock, sleep=clock.sleep, out=io.StringIO())
        sent, = (a["trajectory"] for t, a in stub.calls if t == "play_trajectory" and not cp.is_glide(t, a))
        planned = panel_moves.trajectory()
        for got, want in zip(sent["keyframes"], planned["keyframes"], strict=True):
            for p, name in enumerate(cp.PANELS):
                moved_by = [a - b for a, b in zip(got["patch_target"][name]["temperament_cents"], want["patch_target"][name]["temperament_cents"])]
                for a, b in zip(moved_by, KNOBS[p]):
                    self.assertAlmostEqual(a, b, places=6)
        self.assertNotIn("$tuned", str(stub.calls))

    def test_nothing_bends_the_pitch_under_the_last_chord(self):
        # Seen failing with SG MOD on from eighth 24: LEFT's bass swung 11 to 12 cents either way.
        for k in panel_moves.trajectory()["keyframes"][24:]:
            self.assertEqual([k["patch_target"][p]["sg_mod_on"] for p in cp.PANELS], [False] * 3)

    def last_chord(self):
        """{(time, pitch class): {panel: cents}} every 10 ms from the last chord's start: how far FINE, COARSE and
        the note's tuning knob are planned off the key, for each panel that holds the note then."""
        g = panel_moves.trajectory()
        length = g["duration_ms"] / 1000.0
        frames = [(k["time_norm"] * length, k["patch_target"]) for k in g["keyframes"]]
        notes = held(g)
        start = max(n[1] for n in notes if n[0] == 1)   # LEFT strikes the last chord and holds it to the end
        out = {}
        for i in range(round((length - start) * 100) + 1):
            t = min(start + i / 100.0, length)
            (t0, a), (t1, b) = next((x, y) for x, y in zip(frames, frames[1:]) if t <= y[0])
            for p, s, e, key in notes:
                if s <= t <= e:
                    before, after = (f["fine_cents"] + 100.0 * f["coarse_semitones"] + f["temperament_cents"][key % 12]
                                     for f in (a[cp.PANELS[p - 1]], b[cp.PANELS[p - 1]]))
                    out.setdefault((t, key % 12), {})[p] = before + (after - before) * (t - t0) / (t1 - t0)
        return out

    def test_the_panels_plan_one_pitch_for_a_note_of_the_last_chord(self):
        # Seen failing with the tuning knobs of sounding notes swinging by 4 cents to the end: the three D's were
        # planned up to 5.6 cents apart, and stood 7.2 apart on the synth.
        shared = {at: c for at, c in self.last_chord().items() if len(c) > 1}
        self.assertEqual({pc for _, pc in shared}, {2, 6, 9}, "D, F sharp and A are held by more than one panel")
        self.assertTrue(any(len(c) == 3 for (_, pc), c in shared.items() if pc == 2), "all three hold the D")
        (t, pc), widest = max(shared.items(), key=lambda x: max(x[1].values()) - min(x[1].values()))
        self.assertLessEqual(max(widest.values()) - min(widest.values()), 1.0, f"{cp.PITCH[pc]} at {t:.2f} s: {widest}")

    def test_no_note_of_the_last_chord_sways(self):
        # Seen failing with FINE alone left to swing. It goes alike on the three panels there, so the test above
        # does not see it.
        (t, pc), widest = max(self.last_chord().items(), key=lambda x: max(map(abs, x[1].values())))
        self.assertLessEqual(max(map(abs, widest.values())), 1.0, f"{cp.PITCH[pc]} at {t:.2f} s: {widest}")

    def test_it_ends_in_tune_and_at_pitch(self):
        last = panel_moves.trajectory()["keyframes"][-1]["patch_target"]
        for name in cp.PANELS:
            self.assertEqual([abs(c) for c in last[name]["temperament_cents"]], [0.0] * 12)
            self.assertEqual(last[name]["coarse_semitones"], 0.0)


class SwellingChord(unittest.TestCase):
    def test_every_panel_is_home_when_the_last_chord_comes(self):
        g = swelling_chord.trajectory()
        at = max(n[1] for n in held(g) if n[0] == 1) / swelling_chord.LENGTH_S   # LEFT's third chord
        for k in g["keyframes"]:
            home = [k["patch_target"][n]["coarse_semitones"] == 0 and not any(k["patch_target"][n]["temperament_cents"])
                    for n in cp.PANELS]
            if k["time_norm"] >= at - 1e-4:
                self.assertEqual(home, [True] * 3, k["time_norm"])
        first = g["keyframes"][0]["patch_target"]
        self.assertTrue(all(max(map(abs, first[n]["temperament_cents"])) > 30 for n in cp.PANELS), "scattered at the start")

    def test_a_note_that_sounds_is_never_far_off(self):
        g = swelling_chord.trajectory()
        for p, name in enumerate(cp.PANELS, 1):
            played = {n[3] % 12 for n in held(g) if n[0] == p}
            far = max(abs(k["patch_target"][name]["temperament_cents"][pc]) for k in g["keyframes"] for pc in played)
            self.assertLessEqual(far, 9.0, name)

    def test_the_last_chord_is_c_with_a_ninth_over_the_keys_of_three_octaves(self):
        last = [n for n in held(swelling_chord.trajectory()) if n[2] >= swelling_chord.LENGTH_S - 1e-3]
        self.assertEqual({n[3] % 12 for n in last}, {0, 2, 4, 7})
        self.assertGreaterEqual(max(n[3] for n in last) - min(n[3] for n in last), 36)


class CloudLands(unittest.TestCase):
    def test_the_landing_is_just(self):
        cents = cloud_lands.landing()
        self.assertEqual([round(cents[pc], 1) for pc in (0, 2, 4, 7, 9)], [0.0, 3.9, -13.7, 2.0, -15.6])
        self.assertEqual({k % 12 for k in cloud_lands.CHORD}, set(cloud_lands.RATIOS))

    def test_it_opens_up_only_after_the_loud_legs(self):
        # Two of the four legs hold every key. A step up during them could trip the level guard.
        steps = cloud_lands.steps()
        self.assertGreater(steps[0][0], 2 * cloud_lands.LEG_S + 0.2)
        for knob in (1, 2):
            self.assertEqual([s[knob] for s in steps], sorted(s[knob] for s in steps))

    def test_it_opens_as_far_and_as_long_as_it_did_in_four_jumps(self):
        # 8.2 s in, volumes 0.48 and filters 0.44. The ten seconds of the run do not change.
        at, volume, cutoff = cloud_lands.steps()[-1]
        self.assertAlmostEqual(at, 8.2, delta=0.06)
        self.assertEqual((volume, cutoff), (61, 56))
        last = [c for c in cloud_lands.clip().calls if c.tool == "apply_semantic_patch"][-1]
        self.assertLess(last.at, cloud_lands.STARTS_AT_S + cloud_lands.LEGS * cloud_lands.LEG_S)
        self.assertLess(len(cloud_lands.steps()), 60, "the app keeps 100 undo steps")


class ChordsInTune(unittest.TestCase):
    def test_a_chord_ends_before_the_next_so_a_panel_is_silent(self):
        notes = held(chords_in_tune.score())
        starts = sorted({n[1] for n in notes})
        self.assertEqual(len(starts), len(chords_in_tune.CHORDS))
        for a, b in zip(starts, starts[1:]):
            self.assertTrue(all(n[2] < b for n in notes if n[1] == a), f"the chord at {a:.2f} s")

    def test_the_root_is_the_lowest_key(self):
        # adaptive_ji tunes a chord over its lowest key.
        for name, keys in chords_in_tune.CHORDS:
            root = cp.PITCH.index({"Bb": "A#", "Eb": "D#"}.get(name, name.rstrip("m7")))
            self.assertEqual(min(keys) % 12, root, name)

    def test_it_leaves_room_under_the_level_guard(self):
        # Seen failing with VOLUME at 0.72, 91 of 127: that take peaked 0.6 dB under the guard's line.
        self.assertLessEqual(round(127 * chords_in_tune.VOLUME), 64)

    def test_a_knob_moves_in_every_second_of_the_last_chord_and_only_there(self):
        # Seen failing with CLOSING empty: after the last retune the panel then stood still for two seconds.
        starts = [i * chords_in_tune.CHORD_S for i in range(len(chords_in_tune.CHORDS))]
        steps = chords_in_tune.closing()
        moves = [starts[-1] + s["after_ms"] / 1000 for s in steps]
        self.assertEqual({int(t) for t in moves}, set(range(int(starts[-1]), int(chords_in_tune.LENGTH_S))))
        self.assertTrue(all(chords_in_tune.CHORD_S * 1000 < s["min_hold_ms"] < chords_in_tune.LAST_S * 1000 for s in steps))
        filters = [chords_in_tune.SOUND["cutoff"]] + [s["delayed"]["cutoff"] for s in steps]
        self.assertTrue(all(0 < a - b <= 0.03 for a, b in zip(filters, filters[1:])), "closing, in small steps")


SOURCE = os.path.join(HERE, "..", "..", "crates", "ps3300-core", "src")


def controls(table):
    """The controls of a table of semantic.rs ("PanelParams" or "MixerParams"), in its order."""
    with open(os.path.join(SOURCE, "semantic.rs"), encoding="utf-8") as f:
        text = f.read()
    text = text[text.index(f"struct {table}, partial"):]
    return re.findall(r"^        (\w+): .* = \[(?:pn|mx)::", text[:text.index("\n}\n")], re.M)


# Where the stub's tuning knobs stand: nothing like zero, and no two alike.
KNOBS = [[10.0 * (p + 1) + pc for pc in range(12)] for p in range(3)]
PLAIN = dict(cp.REST_PANEL)
# Every switch on, every depth far up, a slow attack and the longest release, and no value that PLAIN has.
WILD = {k: (not v if isinstance(v, bool) else [37.0] * 12 if isinstance(v, list) else
            {"sg_waveform": "pwm", "scale": "ft16", "mg1_waveform": "white_noise"}[k] if isinstance(v, str) else
            {"coarse_semitones": 7.0, "fine_cents": 50.0}.get(k, 0.987)) for k, v in PLAIN.items()}


def sound(panel, volume, on):
    """A whole starting sound: `panel` three times and the mixer's three channels."""
    out = {name: dict(panel) for name in cp.PANELS}
    out["mixer"] = {f"ch{i}_{what}": v for i in (1, 2, 3) for what, v in (("volume", volume), ("on", on))}
    return out


def lay(state, patch):
    for part, cell in patch.items():
        for name in cp.PANELS if part == "all_panels" else (part,):
            state[name].update(cell)


def first_sound(clip):
    """The call that the clip's first note comes from."""
    return next(c for c in clip.calls if c.tool in ("run_swarm", "play_midi_file", "run_policy", "replay_voice")
                or c.tool == "play_trajectory" and c.args["trajectory"].get("audition_notes"))


def left_by(clip, state):
    """`state` once everything that the clip sends before its first note is in."""
    first = first_sound(clip)
    for c in clip.calls:
        if c is first:
            break
        if c.tool == "apply_semantic_patch":
            lay(state, c.args["patch"])
        elif c.tool == "play_trajectory":
            for k in c.args["trajectory"]["keyframes"]:
                lay(state, k["patch_target"])
        elif c.tool == "set_microtuning":
            lay(state, {"all_panels": {"temperament_cents": [0.0] * 12}})
    spec = first.args.get("policy") or {}
    lay(state, spec.get("setup") or {})
    if "phrase" in spec:
        # The app lays the phrase file's own patch. It refuses a file whose patch leaves any control but the
        # tuning to the player's sound (check_patch in phrase.rs), so one file stands for all of them.
        with open(os.path.join(SOURCE, "phrases", "Black cat.phrase.json"), encoding="utf-8") as f:
            lay(state, json.load(f)["patch"])
    return state


class AnyStartingSound(unittest.TestCase):
    def test_the_two_starting_sounds_differ_in_every_control(self):
        self.assertEqual(set(PLAIN), set(controls("PanelParams")))
        self.assertFalse([k for k in PLAIN if PLAIN[k] == WILD[k]])
        # What the clips leave of the mixer only feeds jacks, and no cord is in one.
        jacks = {c for c in controls("MixerParams") if c.startswith(("sh_", "geg_"))}
        self.assertEqual(set(controls("MixerParams")) - jacks, set(sound(PLAIN, 0.5, True)["mixer"]))

    def test_each_clip_has_the_same_sound_before_its_first_note_whatever_it_starts_on(self):
        # Seen failing on voice_chords (AMP MOD stayed on and two panels beat, as in the first take on the
        # synth), ask_watch_undo, vowel_round, loop_layers and chirp_chatter as they were.
        for clip in (m.clip() for m in TWELVE):
            with self.subTest(clip.name):
                plain, wild = left_by(clip, sound(PLAIN, 0.5, True)), left_by(clip, sound(WILD, 0.987, False))
                # A run leaves the 12 tuning knobs as they are: they are the instrument's own tuning.
                run = first_sound(clip).tool in ("run_policy", "replay_voice")
                left = [f"{part}.{k}" for part in plain for k in plain[part]
                        if plain[part][k] != wild[part][k] and not (run and k == "temperament_cents")]
                self.assertEqual(left, [], "left to the sound that was there")


# The fastest that a trajectory may move a volume, in steps of 127 in 10 ms, the app's grid. A full knob in
# 0.5 s is 2.5. In the first rehearsal on the synth the fade of loop_layers went at up to 0.70, and left no thump.
# The fastest gesture there was vowel_round's: 1.06 up as its first singer enters, and 0.71 down at its end.
STEPS_IN_10_MS = 3.0


def too_fast(state, gesture):
    """Each place where a gesture moves a volume faster than STEPS_IN_10_MS. Leaves `state` as the gesture does."""
    out, was_at = [], 0.0
    for k in gesture["keyframes"]:
        at = k["time_norm"] * gesture["duration_ms"]
        for name, v in k.get("patch_target", {}).get("mixer", {}).items():
            # The app's own easing is linear. Any other goes faster than this in places.
            steps = 127 * abs(v - state["mixer"][name]) if name.endswith("_volume") else 0.0
            if steps > 1 and (k.get("easing", "linear") != "linear" or steps > STEPS_IN_10_MS * (at - was_at) / 10):
                out.append(f"{gesture['name']}: {name} goes {steps:.0f} steps in {at - was_at:.0f} ms")
        lay(state, k.get("patch_target", {}))
        was_at = at
    return out


def jumps(clip, state):
    """Each place where a call of the clip, played from the sound `state`, moves a volume up or down at once by
    more than a step of 127 or a filter up by more than one, where a gesture moves a volume too fast, or where a
    patch moves a volume at all before the music: only a glide may do that."""
    first, out = first_sound(clip), []
    for c in clip.calls:
        if c.tool == "play_trajectory":
            out += [f"{c.at} s: {what}" for what in too_fast(state, c.args["trajectory"])]
        if c.tool != "apply_semantic_patch":
            continue
        before = {(part, k): v for part, cell in state.items() for k, v in cell.items()}
        lay(state, c.args["patch"])
        for (part, k), was in before.items():
            now, volume = state[part][k], part == "mixer" and k.endswith("_volume")
            if not volume and k != "cutoff":
                continue
            steps = round(127 * now) - round(127 * was)
            if volume and c.at < first.at and steps:
                out.append(f"{c.at} s: {k} {was} to {now} with no glide")
            elif c.at >= first.at and (abs(steps) if volume else steps) > 1:
                out.append(f"{c.at} s: {part}.{k} {was} to {now}")
    return out


class NoThumps(unittest.TestCase):
    """A volume that jumps, up or down, leaves a low thump, heard or not, and so does a filter that jumps up. In the
    first take of panel_moves on the synth it came as one load set the volumes to 64, 30 and 30, and the sound the
    synth wakes up with has them near 100, 114 and 105."""

    # The sounds a clip may start on: the two of AnyStartingSound, and one with its volumes all the way up, from
    # which the glide down has the farthest to go.
    STARTS = {"plain": (PLAIN, 0.5, True), "wild": (WILD, 0.987, False), "loud": (PLAIN, 1.0, True)}

    # A run lays its own sound inside the app, and there is no call of the clip's in which it could go in quietly.
    # The glass clip plays runs too, but the tap they are learned from is set by calls.
    SET_BY_CALLS = [m.clip() for m in TWELVE if first_sound(m.clip()).tool not in ("run_policy", "replay_voice")] + [
        cp.Clip("the tap of tap_a_glass", "", "", tap_a_glass.tap_calls(), tap_a_glass.TAP_AT_S + tap_a_glass.TAP_S)]

    def test_no_volume_jumps_and_no_filter_jumps_up(self):
        # Seen failing on cloud_lands with its four jumps of 4 to 8 steps, on every one of these with its sound
        # set by one apply_semantic_patch, and with glides that are jumps: GLIDE_S at 0.02, and the glide's
        # keyframe at 0.01 of its length. Seen failing too, from each start, with the first glide going to 1.0 or
        # to 0.5 in place of 0 and with the first glide taken out: the patch then drops the volumes at once. An
        # undo jumps too: one call is what that clip shows.
        self.assertEqual(len(self.SET_BY_CALLS), 8)
        for clip in self.SET_BY_CALLS:
            for start, of in self.STARTS.items():
                with self.subTest(clip.name, start=start):
                    self.assertEqual(jumps(clip, sound(*of)), [])

    def test_the_volumes_are_up_before_the_music_and_the_glides_do_not_meet(self):
        for clip in self.SET_BY_CALLS:
            with self.subTest(clip.name):
                down, up = (c for c in clip.calls if cp.is_glide(c.tool, c.args))
                patch, = (c for c in clip.calls if c.tool == "apply_semantic_patch" and c.at < first_sound(clip).at)
                self.assertGreaterEqual(patch.at, down.at + cp.GLIDE_S + 0.04)
                self.assertGreater(up.at, patch.at + 0.1)
                ready = up.at + cp.GLIDE_S
                self.assertLessEqual(ready, down.at + cp.READY_S)
                self.assertLess(ready, first_sound(clip).at - 0.1)
                self.assertEqual([c.at for c in clip.calls], sorted(c.at for c in clip.calls))
                between = [c for c in clip.calls if up.at < c.at < ready]
                self.assertEqual(between, [], "a call while the volumes come up")


class Stub:
    """Records every call. `trip` is a level guard stop that the status shows after the clip, `status` what
    the status says besides, and `fails` the error a tool answers with. `taken` is who has control once
    something was refused: "window", "session" or nobody else."""

    def __init__(self, trip=None, status=None, fails=None, taken=None):
        self.calls, self.trip, self.played = [], trip, False
        self.status, self.fails, self.taken, self.failed = status or {}, fails or {}, taken, False

    def tools(self):
        return [t for t, _ in self.calls]

    def control(self):
        mine, other = "MCP session 7 (probe)", "MCP session 9 (probe)"
        taken = self.taken if self.failed else None
        return {"your_session": mine, "you_hold_it": taken is None,
                "lease": None if taken == "window" else {"holder": other if taken else mine},
                "last_window_takeover": {"from": mine, "what": "Stage mode", "secs_ago": 1} if taken == "window" else None}

    def keep_alive(self):
        pass

    def fresh(self):
        return self

    def close(self):
        pass

    def call(self, tool, args):
        if tool == "get_synth_status_and_patch":
            return {**self.status, "connection": {"state": "connected"}, "midi_mode": "multi_channel", "control": self.control(),
                    "patch": {"panels": [{"temperament_cents": row} for row in KNOBS]},
                    "audio_hub": {"last_guard_trip": self.trip if self.played else None}}
        self.calls.append((tool, dict(args)))
        # A glide of the volumes is a play_trajectory as well. "glide" fails those, "play_trajectory" the music.
        name = "glide" if cp.is_glide(tool, args) else tool
        if name in self.fails and args.get("action") != "stop":
            self.failed = True
            raise self.fails[name]
        self.played = self.played or tool in ("play_trajectory", "run_swarm", "play_midi_file")
        return {"path": "/exports/written.mid"} if tool == "export_gesture" else {}


def no(tool):
    """The app's refusal of a call."""
    return cp.base.ToolError(f"{tool}: the person at the workstation is running chirp. Nothing was started")


def lost(tool):
    """A call whose answer got lost, as HttpClient raises it."""
    e = cp.base.ToolError(f"{tool}: no answer from the server: timed out")
    e.__cause__ = TimeoutError("timed out")
    return e


class Clock:
    def __init__(self):
        self.t = 0.0

    def __call__(self):
        return self.t

    def sleep(self, s):
        self.t += s


class Player(unittest.TestCase):
    def play(self, mod, stub, **kw):
        clock = Clock()
        cp.play(stub, mod.clip(), clock=clock, sleep=clock.sleep, out=io.StringIO(), **kw)
        return clock.t

    def test_each_clip_plays_its_calls_and_puts_the_sound_back(self):
        for mod in CLIPS:
            stub = Stub()
            took = self.play(mod, stub, record="take_1")
            tools = [t for t, _ in stub.calls]
            self.assertEqual(tools, ["record_session"] + [c.tool for c in mod.clip().calls] + ["record_session", "undo_or_redo"])
            self.assertEqual(stub.calls[-1][1], {"direction": "restore"})
            self.assertGreaterEqual(took, 12.0)

    def test_the_midi_file_played_is_the_one_just_written(self):
        stub = Stub()
        self.play(chords_in_tune, stub)
        (args,) = [a for t, a in stub.calls if t == "play_midi_file"]
        self.assertEqual((args["path"], args["tuning"]), ("/exports/written.mid", "adaptive_ji"))

    def stopped(self, mod, stub, record="take_1"):
        """Play a clip that ends in an error. Gives what was printed and the error."""
        clock, out = Clock(), io.StringIO()
        with self.assertRaises((cp.base.ToolError, KeyboardInterrupt)) as e:
            cp.play(stub, mod.clip(), record, clock=clock, sleep=clock.sleep, out=out)
        return out.getvalue(), e.exception

    def test_nothing_starts_while_something_else_plays_and_that_is_named(self):
        # A Stage mode is a run_policy job too.
        for status, named in (({"jobs": [{"job_id": "job-3", "tool": "run_policy", "state": "running"}]}, "run_policy (job-3)"),
                              ({"jobs": [{"job_id": "job-4", "tool": "measure", "state": "cancelling"}]}, "measure (job-4)"),
                              ({"trajectory": {"name": "Theirs"}}, "a trajectory"),
                              ({"midi_playback": {"name": "Theirs"}}, "a MIDI file")):
            for mod in CLIPS + (loop_layers,):
                stub = Stub(status=status)
                _, error = self.stopped(mod, stub)
                self.assertIn(f"{named} is playing, so the clip was not started", str(error))
                self.assertEqual(stub.calls, [])

    def test_a_first_call_the_app_refuses_ends_only_the_recording(self):
        for record, sent in ((None, ["play_trajectory"]),
                             ("take_1", ["record_session", "play_trajectory", "record_session"])):
            stub = Stub(fails={"glide": no("play_trajectory")})
            said, _ = self.stopped(panel_moves, stub, record)
            self.assertEqual(stub.tools(), sent)
            self.assertIn("is running chirp", said)

    def test_a_refusal_once_the_volumes_moved_brings_them_back_and_sends_no_panic(self):
        # Seen failing with a glide counted as sound: what somebody else plays by then would stop.
        stub = Stub(fails={"apply_semantic_patch": no("apply_semantic_patch")})
        said, _ = self.stopped(panel_moves, stub, None)
        self.assertEqual(stub.tools(), ["play_trajectory", "apply_semantic_patch", "undo_or_redo"])
        self.assertIn("your sound is back\n", said)

    def test_ctrl_c_in_a_glide_waits_for_its_end_before_the_sound_goes_back(self):
        # Seen failing with the wait taken out of put_back: the sound went back 0.3 s before the glide ended,
        # and the glide would have gone on over it.
        clock, when, glide_at = Clock(), {}, panel_moves.clip().calls[2].at

        class Timed(Stub):
            def call(self, tool, args):
                when[tool] = clock()
                return super().call(tool, args)

        def sleep(s):
            clock.sleep(s)
            if clock() > glide_at and "pressed" not in when:
                clock.t = when["pressed"] = glide_at + 0.2
                raise KeyboardInterrupt
        stub = Timed()
        with self.assertRaises(KeyboardInterrupt):
            cp.play(stub, panel_moves.clip(), clock=clock, sleep=sleep, out=io.StringIO())
        self.assertEqual(stub.tools(), ["play_trajectory", "apply_semantic_patch", "play_trajectory", "undo_or_redo"])
        self.assertGreaterEqual(when["undo_or_redo"], when["play_trajectory"] + cp.GLIDE_S)

    def test_a_recording_the_app_refuses_is_not_stopped(self):
        # It would be somebody else's that is stopped.
        stub = Stub(fails={"record_session": no("record_session")})
        self.stopped(panel_moves, stub)
        self.assertEqual(stub.tools(), ["record_session"])

    def test_a_sound_the_app_refuses_sends_no_panic_and_the_clips_own_change_goes_back(self):
        for mod, tool in ((panel_moves, "play_trajectory"), (cloud_lands, "run_swarm"), (chords_in_tune, "play_midi_file")):
            stub = Stub(fails={tool: no(tool)})
            said, _ = self.stopped(mod, stub)
            self.assertEqual(stub.tools()[-3:], [tool, "record_session", "undo_or_redo"])
            self.assertNotIn("stop_trajectory_and_panic", stub.tools())
            self.assertEqual(stub.calls[-1][1], {"direction": "restore"})
            self.assertIn("your sound is back\n", said)

    def test_a_start_whose_answer_got_lost_ends_in_panic(self):
        stub = Stub(fails={"play_trajectory": lost("play_trajectory")})
        self.stopped(panel_moves, stub)
        self.assertEqual(stub.tools()[-2:], ["stop_trajectory_and_panic", "record_session"])

    def test_a_refusal_while_the_clip_still_has_control_ends_in_panic(self):
        # Nobody else can play then, so what sounds is the clip's.
        stub = Stub(fails={"set_microtuning": no("set_microtuning")})
        self.stopped(cloud_lands, stub)
        self.assertEqual(stub.tools()[-3:], ["set_microtuning", "stop_trajectory_and_panic", "record_session"])

    def test_control_lost_while_the_clip_sounds_sends_no_panic_and_says_who(self):
        for taken, who in (("window", "the window took control (Stage mode)"), ("session", "MCP session 9 (probe) has control now")):
            stub = Stub(fails={"undo_or_redo": no("undo_or_redo")}, taken=taken)
            said, _ = self.stopped(panel_moves, stub)
            self.assertIn(f"control lost: {who}. What plays now goes on\n", said)
            self.assertIn("your sound is not back yet", said)
            self.assertNotIn("stop_trajectory_and_panic", stub.tools())
            self.assertEqual(stub.calls[-3][1], {"action": "stop"}, "the recording")

    def test_a_loop_the_clip_set_going_stops_when_control_is_lost(self):
        stub = Stub(fails={"play_trajectory": no("play_trajectory")}, taken="window")
        self.stopped(loop_layers, stub)
        self.assertEqual(stub.calls[-3:], [("looper", {"action": "stop"}), ("record_session", {"action": "stop"}),
                                           ("undo_or_redo", {"direction": "restore"})])
        self.assertNotIn("stop_trajectory_and_panic", stub.tools())

    def test_clearing_the_loop_is_no_sound_of_the_clips(self):
        stub = Stub(fails={"apply_semantic_patch": no("apply_semantic_patch")})
        self.stopped(loop_layers, stub)
        self.assertEqual(stub.tools(), ["record_session", "looper", "play_trajectory", "apply_semantic_patch", "record_session", "undo_or_redo"])

    def test_ctrl_c_while_the_clip_sounds_ends_in_panic(self):
        # A trajectory, a swarm and a MIDI file: each one alone is enough.
        for mod in (panel_moves, cloud_lands, chords_in_tune):
            stub = Stub(fails={"undo_or_redo": KeyboardInterrupt()})
            said, _ = self.stopped(mod, stub, None)
            self.assertEqual(stub.tools()[-1], "stop_trajectory_and_panic", mod.__name__)
            self.assertIn("stopped: Ctrl-C\n", said)

    def test_a_loop_alone_ends_in_panic_while_the_clip_has_control(self):
        # The first press is in and the three parts are refused, so the loop is all that sounds.
        stub = Stub(fails={"play_trajectory": no("play_trajectory")})
        self.stopped(loop_layers, stub)
        self.assertEqual(stub.tools()[-3:], ["play_trajectory", "stop_trajectory_and_panic", "record_session"])

    def test_a_second_call_the_app_refuses_does_not_forget_the_first(self):
        # Forgotten, the loop that the first press set going would play on.
        begun, stub = {"looper"}, Stub(fails={"looper": no("looper")})
        with self.assertRaises(cp.base.ToolError):
            cp.begin(stub, "looper", {"action": "press"}, begun)
        self.assertEqual(begun, {"looper"})

    def test_a_change_of_tuning_alone_goes_back(self):
        stub = Stub()
        cp.let_go(stub, {"set_microtuning"}, io.StringIO())
        self.assertEqual(stub.calls, [("undo_or_redo", {"direction": "restore"})])

    def test_an_app_that_does_not_say_who_has_control_leaves_it_with_the_clip(self):
        # What the clip started may still be on then, so it ends in PANIC.
        class Gone(Stub):
            def call(self, tool, args):
                if tool == "get_synth_status_and_patch":
                    raise lost(tool)
                return super().call(tool, args)
        stub = Gone()
        cp.let_go(stub, {"play_trajectory"}, io.StringIO())
        self.assertEqual(stub.tools(), ["stop_trajectory_and_panic"])

    def test_a_takeover_from_somebody_else_is_not_told_as_the_clips(self):
        stub = Stub(taken="session")
        stub.failed = True
        control = dict(stub.control(), last_window_takeover={"from": "MCP session 3 (probe)", "what": "CUTOFF knob", "secs_ago": 90})
        stub.control = lambda: control
        self.assertEqual(cp.control_lost(stub), "MCP session 9 (probe) has control now")

    def test_a_clip_the_level_guard_cut_short_does_not_pass_for_played(self):
        # In the first rehearsal the guard stopped the chord 7.6 s in, and every call had been accepted.
        stub = Stub(trip={"at_unix_ms": 5, "level_dbfs": -2.5})
        with self.assertRaisesRegex(cp.base.ToolError, "level guard"):
            self.play(swelling_chord, stub)

    def test_a_dry_run_only_asks(self):
        for mod in CLIPS:
            stub = Stub()
            cp.dry_run(stub, mod.clip(), out=io.StringIO())
            self.assertTrue(stub.calls)
            self.assertTrue(all(a.get("dry_run") is True for _, a in stub.calls), stub.calls)
            # The app refuses a field it does not know. Seen failing with the mark left in.
            self.assertNotIn("$tuned", str(stub.calls))


if __name__ == "__main__":
    unittest.main()
