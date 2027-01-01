"""Offline tests for the planned_speech package: wire encodings, the writer's timing, the guard on
protected controls, a written file, a phrase file, the hiss rule, and two synthetic clips planned
from end to end. No recording, no network, no synth.

    python3 -IB scripts/measure/test_planned_speech.py

Each synthetic clip is planned once and shared: one plan takes about ten seconds.
"""
import contextlib
import dataclasses
import hashlib
import io
import json
import math
import os
import pathlib
import re
import struct
import sys
import tempfile
import types
import unittest
from unittest import mock

import numpy as np
from scipy.io import wavfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from planned_speech import __main__ as command_line  # noqa: E402
from planned_speech import hiss, laws, midi, noise, phrase, plan  # noqa: E402
from planned_speech.analysis import SILENT, UNVOICED, VOICED, classify, front_end, runs  # noqa: E402
from planned_speech.hiss import DEFAULT as HISS_SETTINGS  # noqa: E402
from planned_speech.noise import DEFAULT as NOISE_SETTINGS  # noqa: E402
from planned_speech.voiced import DEFAULT as VOICED_SETTINGS  # noqa: E402
from planned_speech.voiced import FIT_TOP_HZ, HARMONICS, center_hz, left_hz  # noqa: E402

LEFT, CENTER, RIGHT = 1, 2, 3
# The app's control numbers (crates/ps3300-core/src/cc.rs), written out here so that a slip in the
# package's own table shows.
CONTROL_NUMBER = {
    "fine_cents": 34, "coarse_semitones": 35, "sg_mod_mg1": 36, "cutoff": 39, "peak": 40, "em_attack": 45,
    "em_decay": 46, "em_sustain": 47, "em_release": 48, "reso_intensity": 50, "reso_1": 51, "reso_2": 52,
    "reso_3": 53, "amp_mod": 54, "mg1_freq": 55, "sg_waveform": 88, "mg1_waveform": 89, "scale": 90,
    "sg_mod_on": 92, "amp_mod_on": 95,
}
VOLUME_NUMBER = {"vol1": 22, "vol2": 23, "vol3": 24}
UNIT_FIELDS = ["sg_mod_mg1", "cutoff", "peak", "em_attack", "em_decay", "em_sustain", "em_release", "reso_intensity",
               "reso_1", "reso_2", "reso_3", "amp_mod", "mg1_freq"]

# What no file may write, as (MIDI channel, control). On every panel: PWM, DLPF MOD EXT, KBD VOLUME
# BALANCE, AMP MOD, MG2 FREQ and the twelve TEMPERAMENT pots.
PANEL_PROTECTED = [33, 44, 49, 54, 56] + list(range(57, 63)) + list(range(80, 86))
LEFT_RESONANCE_INT = (LEFT, 50)
RIGHT_CUTOFF = (RIGHT, 39)
# The writer's guard also refuses every control under 29 that is not a mixer volume on channel 1.
MIXER_VOLUMES = [22, 23, 24]
GUARD_REFUSES = (
    [(channel, number) for channel in (1, 2, 3) for number in PANEL_PROTECTED]
    + [LEFT_RESONANCE_INT, RIGHT_CUTOFF]
    + [(channel, number) for channel in (1, 2, 3) for number in range(0, 29) if number not in MIXER_VOLUMES]
    + [(channel, number) for channel in (2, 3) for number in MIXER_VOLUMES]
)
# The file scan has its own list: PWM on LEFT and CENTER only, and of the mixer the S&H clock and
# the envelope times.
SCAN_NAMES = sorted(
    {LEFT_RESONANCE_INT, RIGHT_CUTOFF, (LEFT, 33), (CENTER, 33)}
    | {(channel, number) for channel in (1, 2, 3)
       for number in [44, 49, 54, 56] + list(range(57, 63)) + list(range(80, 86)) + [25, 26, 27, 28]}
)
# Every control the planner writes, as (MIDI channel, control).
PLANNER_WRITES = (
    [(LEFT, number) for number in (22, 23, 24, 34, 35, 39, 51, 52, 53)]
    + [(CENTER, number) for number in (34, 35, 39, 51, 52, 53, 92)]
    + [(RIGHT, number) for number in (36, 50, 51, 52, 53, 88, 90)]
)

SAMPLE_RATE = 48000
CLIP_S = 0.62
BURST_S = (0.05, 0.10)
VOICE_S = (0.10, 0.50)
PITCH_HZ = (130.0, 110.0)
RESONANCES_HZ = ((500.0, 750.0), (1700.0, 1200.0), (2600.0, 2600.0))
RESONANCE_WIDTHS_HZ = (80.0, 100.0, 140.0)

# The second clip, for the hiss rule: a voice with hiss over its middle, cut off into noise.
HISS_CLIP_S = 0.66
HISS_VOICE_S = (0.05, 0.40)
HISS_OVER_S = (0.18, 0.28)
HISS_AFTER_S = (0.40, 0.50)
HISS_PITCH_HZ = (125.0, 115.0)
HISS_RESONANCES_HZ = ((600.0, 600.0), (1500.0, 1500.0), (2500.0, 2500.0))


def glide(ends, share):
    """A value on its way from ends[0] to ends[1], `share` of the way there."""
    return ends[0] + (ends[1] - ends[0]) * share


def pulse_train(count, span_s, pitch_hz, resonances_hz, fade_out_s=0.010):
    """`count` samples, silent but for a pulse train over span_s with gliding pitch through three
    gliding resonances. It fades in over 10 ms and out over fade_out_s. Its peak is 1."""
    first = int(span_s[0] * SAMPLE_RATE)
    last = int(span_s[1] * SAMPLE_RATE)
    fade_in = 0.010 * SAMPLE_RATE
    fade_out = fade_out_s * SAMPLE_RATE
    voice = [0.0] * count
    phase = 0.0
    tilted = 0.0
    memory = [[0.0, 0.0] for _ in resonances_hz]
    for n in range(first, last):
        share = (n - first) / (last - first)
        phase += glide(pitch_hz, share) / SAMPLE_RATE
        pulse = 0.0
        if phase >= 1.0:
            phase -= 1.0
            pulse = 1.0
        # One pole takes the pulse train's flat spectrum down 6 dB an octave, as a voice's falls.
        tilted = pulse + 0.95 * tilted
        y = tilted
        for k, ends in enumerate(resonances_hz):
            c = -math.exp(-2.0 * math.pi * RESONANCE_WIDTHS_HZ[k] / SAMPLE_RATE)
            b = 2.0 * math.exp(-math.pi * RESONANCE_WIDTHS_HZ[k] / SAMPLE_RATE)
            b *= math.cos(2.0 * math.pi * glide(ends, share) / SAMPLE_RATE)
            y = (1.0 - b - c) * y + b * memory[k][0] + c * memory[k][1]
            memory[k][1] = memory[k][0]
            memory[k][0] = y
        voice[n] = y * min(1.0, (n - first) / fade_in, (last - n) / fade_out)
    clip = np.array(voice)
    return clip / np.max(np.abs(clip))


def as_16_bit(clip):
    """A clip at half scale in whole 16-bit steps, so that it is the same on every machine."""
    return np.round(clip * 0.5 * 32767.0) / 32768.0


def synthetic_clip(seed=7):
    """A burst of low noise, then a pulse train with falling pitch through three resonances, two
    of them moving."""
    clip = pulse_train(int(CLIP_S * SAMPLE_RATE), VOICE_S, PITCH_HZ, RESONANCES_HZ)
    start = int(BURST_S[0] * SAMPLE_RATE)
    end = int(BURST_S[1] * SAMPLE_RATE)
    # White noise under a six-sample average, dying away in 12 ms.
    white = np.random.RandomState(seed).uniform(-1.0, 1.0, end - start + 5)
    burst = np.convolve(white, np.ones(6) / 6, "valid") * np.exp(-np.arange(end - start) / (0.012 * SAMPLE_RATE))
    clip[start:end] += 0.25 * burst / np.max(np.abs(burst))
    return as_16_bit(clip)


def hiss_clip():
    """A pulse train with hiss over its middle, cut off within a millisecond into noise alone.

    Both noises are differenced white noise, the hiss twice over, so nearly all of the hiss lies
    above the pulse train's resonances and little of either reaches the low band.
    """
    clip = pulse_train(int(HISS_CLIP_S * SAMPLE_RATE), HISS_VOICE_S, HISS_PITCH_HZ, HISS_RESONANCES_HZ,
                       fade_out_s=0.001)
    start, end = (int(t * SAMPLE_RATE) for t in HISS_OVER_S)
    over = np.diff(np.random.RandomState(11).uniform(-1.0, 1.0, end - start + 2), 2)
    edges = np.minimum(np.arange(end - start), np.arange(end - start)[::-1]) / (0.005 * SAMPLE_RATE)
    clip[start:end] += 0.2 * over / np.max(np.abs(over)) * np.minimum(1.0, edges)
    start, end = (int(t * SAMPLE_RATE) for t in HISS_AFTER_S)
    after = np.diff(np.random.RandomState(5).uniform(-1.0, 1.0, end - start + 1))
    fall = np.minimum(1.0, np.arange(end - start)[::-1] / (0.010 * SAMPLE_RATE))
    clip[start:end] += 0.2 * after / np.max(np.abs(after)) * fall
    return as_16_bit(clip)


_SHARED = {}
_SHARED_HISS = {}


def written(planned):
    """A plan as its start frame, the events that reach the synth, the file and the manifest."""
    starts, frames = plan.join([planned])
    quantized = midi.quantize(plan.events([planned], starts, frames), start=plan.setup_start(plan.SETUP),
                              lead_s=planned.settings["lead_ms"] / 1000.0)
    data, manifest = plan.control_file([planned])
    return dict(plan=planned, start=starts[0], quantized=quantized, data=data, manifest=manifest)


def shared():
    """The synthetic clip, its plan and its file, made once."""
    if not _SHARED:
        _SHARED.update(written(plan.plan_clip(synthetic_clip(), SAMPLE_RATE, name="synthetic")))
    return _SHARED


def shared_hiss():
    """The clip with hiss in it, its plan and its file, made once."""
    if not _SHARED_HISS:
        _SHARED_HISS.update(written(plan.plan_clip(hiss_clip(), SAMPLE_RATE, name="hiss")))
    return _SHARED_HISS


def messages_of(data):
    """Every channel message of a file as (tick, MIDI channel, kind, first byte, second byte),
    track after track, read with the package's independent reader."""
    out = []
    for track in midi.read_messages(data):
        for tick, status, first, second in track:
            out.append((tick, (status & 0x0F) + 1, status & 0xF0, first, second))
    return out


def notes_of(data):
    """Per MIDI channel, the notes of a file as (key, tick it starts, tick it is released)."""
    notes = {}
    sounding = {}
    for tick, channel, kind, key, velocity in messages_of(data):
        if kind == 0x90 and velocity > 0:
            sounding[(channel, key)] = tick
        elif kind in (0x80, 0x90):
            notes.setdefault(channel, []).append((key, sounding.pop((channel, key)), tick))
    return {channel: sorted(found) for channel, found in notes.items()}


def by_hand(messages):
    """A one-track Standard MIDI File from (status, first, second) messages a millisecond apart,
    built without the package's writer."""
    body = b"".join(bytes([1, status, first, second]) for status, first, second in messages) + b"\x00\xff\x2f\x00"
    return b"MThd" + struct.pack(">IHHH", 6, 1, 1, 500) + b"MTrk" + struct.pack(">I", len(body)) + body


class WireEncoding(unittest.TestCase):
    """A value as its control number and 7-bit value, and back."""

    def wire(self, panel, field, value):
        """One control change through the writer, read back independently: (channel, control, value)."""
        found = messages_of(midi.smf_bytes([midi.control(0.0, panel, field, value)]))
        self.assertEqual(len(found), 1)
        tick, channel, kind, number, sent = found[0]
        self.assertEqual((tick, kind), (0, 0xB0))
        return channel, number, sent

    def test_a_knob_spans_0_to_127(self):
        for value, sent in ((0.0, 0), (1.0, 127), (0.25, 32), (0.5, 64), (0.3, 38), (-0.2, 0), (1.7, 127)):
            self.assertEqual(midi.to_cc("cutoff", value), sent, value)
        self.assertEqual(midi.from_cc("cutoff", 0), 0.0)
        self.assertEqual(midi.from_cc("cutoff", 127), 1.0)
        self.assertEqual(midi.from_cc("cutoff", 38), 38 / 127)

    def test_a_bipolar_field_has_63_steps_up_and_64_down(self):
        for field, travel in (("coarse_semitones", 7.0), ("fine_cents", 100.0)):
            self.assertEqual(midi.to_cc(field, 0.0), 64)
            self.assertEqual(midi.to_cc(field, travel), 64 + 63)
            self.assertEqual(midi.to_cc(field, -travel), 64 - 64)
            self.assertEqual(midi.to_cc(field, travel * 21 / 63), 64 + 21)
            self.assertEqual(midi.to_cc(field, -travel * 21 / 64), 64 - 21)
            self.assertEqual(midi.to_cc(field, 2 * travel), 127)
            self.assertEqual(midi.to_cc(field, -2 * travel), 0)
            self.assertEqual(midi.from_cc(field, 64), 0.0)
            self.assertEqual(midi.from_cc(field, 127), travel)
            self.assertEqual(midi.from_cc(field, 0), -travel)
            self.assertEqual(midi.from_cc(field, 65), travel / 63)
            self.assertEqual(midi.from_cc(field, 63), -travel / 64)

    def test_a_switch_is_0_or_127(self):
        for field in ("sg_mod_on", "amp_mod_on"):
            self.assertEqual(midi.to_cc(field, True), 127)
            self.assertEqual(midi.to_cc(field, False), 0)
            self.assertIs(midi.from_cc(field, 127), True)
            self.assertIs(midi.from_cc(field, 64), True)
            self.assertIs(midi.from_cc(field, 63), False)
            self.assertIs(midi.from_cc(field, 0), False)

    def test_scale_is_a_four_way_selector(self):
        sent = {"ft16": 0, "ft8": 42, "ft4": 85, "ft2": 127}
        for name, value in sent.items():
            self.assertEqual(midi.to_cc("scale", name), value)
        for value in range(128):
            self.assertEqual(midi.from_cc("scale", value), ("ft16", "ft8", "ft4", "ft2")[value // 32])
        with self.assertRaises(ValueError):
            midi.to_cc("scale", "ft32")

    def test_the_six_way_selectors(self):
        waves = ["triangle", "sawtooth", "rectangle_1", "rectangle_2", "pulse", "pwm"]
        self.assertEqual([midi.to_cc("sg_waveform", name) for name in waves], [0, 25, 51, 76, 102, 127])
        noises = ["triangle", "saw_1", "saw_2", "rectangle", "pink_noise", "white_noise"]
        self.assertEqual([midi.to_cc("mg1_waveform", name) for name in noises], [0, 25, 51, 76, 102, 127])
        self.assertEqual([midi.from_cc("mg1_waveform", value) for value in (0, 21, 22, 102, 127)],
                         ["triangle", "triangle", "saw_1", "pink_noise", "white_noise"])

    def test_a_mixer_volume_is_its_raw_value(self):
        for value, sent in ((0, 0), (77, 77), (127, 127), (63.6, 64), (-5, 0), (300, 127)):
            self.assertEqual(midi.to_cc("vol2", value), sent)
        self.assertEqual(midi.from_cc("vol2", 77), 77)

    def test_every_7_bit_value_comes_back(self):
        for field in list(CONTROL_NUMBER) + list(VOLUME_NUMBER):
            for value in range(128):
                back = midi.to_cc(field, midi.from_cc(field, value))
                if field in ("scale", "sg_waveform", "mg1_waveform", "sg_mod_on", "amp_mod_on"):
                    # A selector or a switch has fewer positions than values: the position comes back.
                    self.assertEqual(midi.from_cc(field, back), midi.from_cc(field, value), (field, value))
                else:
                    self.assertEqual(back, value, (field, value))

    def test_each_field_goes_out_on_its_own_control_number(self):
        self.assertEqual(midi.PANEL_CC, CONTROL_NUMBER)
        self.assertEqual(midi.MIXER_CC, VOLUME_NUMBER)
        sample = {"scale": "ft4", "sg_waveform": "pulse", "mg1_waveform": "pink_noise", "sg_mod_on": True,
                  "amp_mod_on": True, "coarse_semitones": -3.5, "fine_cents": 50.0}
        value_sent = {"scale": 85, "sg_waveform": 102, "mg1_waveform": 102, "sg_mod_on": 127, "amp_mod_on": 127,
                      "coarse_semitones": 32, "fine_cents": 96}
        for field, number in CONTROL_NUMBER.items():
            if field == "amp_mod":
                continue        # protected on every panel: see ProtectedControls
            for panel in (LEFT, CENTER, RIGHT):
                if (panel, number) in (LEFT_RESONANCE_INT, RIGHT_CUTOFF):
                    continue
                expected = (panel, number, value_sent.get(field, 64))
                self.assertEqual(self.wire(panel, field, sample.get(field, 0.5)), expected, field)
        for field, number in VOLUME_NUMBER.items():
            self.assertEqual(self.wire(0, field, 77), (1, number, 77))

    def test_a_field_with_no_control_is_refused(self):
        for call in (lambda: midi.to_cc("sg_mod_ext", 0.0), lambda: midi.from_cc("pwm", 5),
                     lambda: midi.smf_bytes([midi.control(0.0, CENTER, "vol1", 5)]),
                     lambda: midi.smf_bytes([midi.control(0.0, 0, "cutoff", 0.5)]),
                     lambda: midi.smf_bytes([midi.control(0.0, 4, "cutoff", 0.5)])):
            with self.assertRaises(ValueError):
                call()


class Quantize(unittest.TestCase):
    """What midi.quantize() lets through, and in what order."""

    def test_with_no_lead_control_changes_land_on_the_10_ms_grid_and_notes_keep_their_millisecond(self):
        out = midi.quantize([midi.control(0.196, LEFT, "cutoff", 0.5), midi.note_on(0.196, LEFT, 60),
                             midi.note_off(0.296, LEFT, 60)])
        sent = [(round(t, 6), kind) for t, kind, _, _, _ in out]
        self.assertEqual(sent, [(0.196, "on"), (0.2, "cc"), (0.296, "off")])

    def test_told_the_lead_each_control_change_keeps_its_planned_millisecond(self):
        # Three frames planned at 200, 210 and 220 ms, every event sent 4 ms early.
        events = [midi.control(0.196, LEFT, "cutoff", 0.5), midi.note_on(0.196, LEFT, 60),
                  midi.control(0.206, LEFT, "cutoff", 0.6), midi.control(0.206, 0, "vol1", 50),
                  midi.control(0.216, LEFT, "cutoff", 0.7), midi.note_off(0.216, LEFT, 60)]
        out = midi.quantize(events, lead_s=0.004)
        sent = [(round(t, 6), kind, what) for t, kind, _, what, _ in out]
        self.assertEqual(sent, [(0.196, "cc", "cutoff"), (0.196, "on", 60), (0.206, "cc", "cutoff"),
                                (0.206, "cc", "vol1"), (0.216, "off", 60), (0.216, "cc", "cutoff")])
        self.assertEqual([midi.to_cc(what, value) for _, kind, _, what, value in out if kind == "cc"],
                         [64, 76, 50, 89])
        # A control change planned between two frames goes to the nearer frame's millisecond.
        between = midi.quantize([midi.control(0.199, LEFT, "cutoff", 0.5), midi.control(0.203, LEFT, "peak", 0.5)],
                                lead_s=0.004)
        self.assertEqual([(round(t, 6), what) for t, _, _, what, _ in between], [(0.196, "cutoff"), (0.206, "peak")])

    def test_the_last_value_in_a_tick_wins_and_a_held_value_is_dropped(self):
        events = [midi.control(0.100, LEFT, "cutoff", 0.2), midi.control(0.104, LEFT, "cutoff", 0.5),
                  midi.control(0.110, LEFT, "cutoff", 0.5), midi.control(0.120, LEFT, "cutoff", 1.0)]
        self.assertEqual([(round(t, 6), midi.to_cc(field, value)) for t, _, _, field, value in midi.quantize(events)],
                         [(0.1, 64), (0.12, 127)])
        held = {(LEFT, "cutoff"): 64}
        self.assertEqual([(round(t, 6), midi.to_cc(field, value))
                          for t, _, _, field, value in midi.quantize(events, start=held)], [(0.12, 127)])

    def test_in_one_millisecond_a_release_goes_first_and_a_start_last(self):
        out = midi.quantize([midi.note_on(0.3, LEFT, 62), midi.control(0.3, LEFT, "cutoff", 0.5),
                             midi.note_off(0.3, LEFT, 60)])
        self.assertEqual([kind for _, kind, _, _, _ in out], ["off", "cc", "on"])


class LateControls(unittest.TestCase):
    """The check for panel controls that trail a note of their panel, and the refusal of a file
    that holds any."""

    def test_a_panel_control_1_to_5_ms_after_a_note_on_of_its_panel_is_found(self):
        note = 0.196
        events = [midi.control(0.190, LEFT, "cutoff", 0.1),         # before the note
                  midi.control(note, LEFT, "cutoff", 0.2),          # in the note's own millisecond
                  midi.note_on(note, LEFT, 60),
                  midi.control(0.197, LEFT, "cutoff", 0.3),         # 1 ms after
                  midi.control(0.200, LEFT, "reso_1", 0.4),
                  midi.control(0.201, LEFT, "cutoff", 0.5),         # 5 ms after
                  midi.control(0.202, LEFT, "cutoff", 0.6),         # 6 ms after
                  midi.control(0.198, CENTER, "cutoff", 0.7),       # another panel
                  midi.control(0.198, 0, "vol1", 50),               # a mixer volume
                  midi.note_off(0.230, LEFT, 60),                   # a release is no start
                  midi.control(0.232, LEFT, "cutoff", 0.8)]
        self.assertEqual(midi.late_controls(events),
                         [(LEFT, note, 0.197, "cutoff"), (LEFT, note, 0.2, "reso_1"), (LEFT, note, 0.201, "cutoff")])
        on_center = [midi.note_on(0.3, CENTER, 60), midi.control(0.304, CENTER, "sg_mod_on", False)]
        self.assertEqual(midi.late_controls(on_center), [(CENTER, 0.3, 0.304, "sg_mod_on")])
        together = [midi.control(0.3, RIGHT, "reso_1", 0.5), midi.note_on(0.3, RIGHT, 61)]
        self.assertEqual(midi.late_controls(together), [])

    def test_a_file_whose_controls_trail_their_notes_is_refused(self):
        # A key cluster that starts on the frame at 700 ms with a band planned on that same frame,
        # as when one kind of noise follows another with no gap. Every event is sent 4 ms early.
        planned = mock.Mock(frames=10, settings={"lead_ms": 4.0}, key=60, gain_db=0.0)
        planned.name = "none"
        together = [midi.control(0.696, RIGHT, "reso_1", 0.5), midi.note_on(0.696, RIGHT, 61),
                    midi.note_off(0.746, RIGHT, 61)]
        keeps_the_lead = midi.quantize

        def on_the_unmoved_grid(events, start=None, lead_s=0.0):
            """midi.quantize() as if it were never told the lead."""
            return keeps_the_lead(events, start=start)

        with mock.patch.object(plan, "events", lambda plans, starts, frames: together):
            # The writer keeps the band in its millisecond, ahead of the note, and the file passes.
            data, manifest = plan.control_file([planned])
            self.assertEqual([(tick, kind) for tick, _, kind, _, _ in messages_of(data)],
                             [(696, 0xB0), (696, 0x90), (746, 0x80)])
            self.assertEqual(manifest["counts"]["controls_just_after_their_note"], 0)
            # Back on the unmoved 10 ms grid the band would land at 700 ms, 4 ms after its note.
            with mock.patch.object(midi, "quantize", on_the_unmoved_grid):
                with self.assertRaises(midi.LateControl) as refused:
                    plan.control_file([planned])
        self.assertTrue(str(refused.exception).startswith(
            "1 panel controls land 1 to 5 ms after a note-on of their panel"), str(refused.exception))
        self.assertIn("(3, 0.696, 0.7, 'reso_1')", str(refused.exception))
        self.assertTrue(issubclass(midi.LateControl, ValueError))


class ProtectedControls(unittest.TestCase):
    """The writer's guard, and the scan that looks at a file without the writer's tables."""

    def test_the_guard_refuses_every_protected_control(self):
        for channel, number in GUARD_REFUSES:
            with self.assertRaises(midi.ProtectedControl, msg=f"channel {channel} control {number}"):
                midi.check_wire(channel - 1, number)
        self.assertTrue(issubclass(midi.ProtectedControl, ValueError))

    def test_the_guard_passes_what_the_planner_writes(self):
        for channel, number in PLANNER_WRITES:
            midi.check_wire(channel - 1, number)

    def test_the_writer_refuses_a_protected_field_by_name(self):
        for panel, field in ((LEFT, "reso_intensity"), (RIGHT, "cutoff"), (LEFT, "amp_mod"), (CENTER, "amp_mod"),
                             (RIGHT, "amp_mod")):
            with self.assertRaises(midi.ProtectedControl, msg=f"panel {panel} {field}"):
                midi.smf_bytes([midi.control(0.0, panel, field, 0.5)])
        # The same fields on the other panels are written: RESONANCE INT on CENTER and RIGHT,
        # CUTOFF on LEFT and CENTER.
        allowed = ((CENTER, "reso_intensity"), (RIGHT, "reso_intensity"), (LEFT, "cutoff"), (CENTER, "cutoff"))
        for panel, field in allowed:
            self.assertEqual(len(messages_of(midi.smf_bytes([midi.control(0.0, panel, field, 0.5)]))), 1)

    def test_the_writer_refuses_every_protected_control_whatever_the_table_names(self):
        for channel, number in GUARD_REFUSES:
            with mock.patch.dict(midi.PANEL_CC, {"probe": number}):
                with self.assertRaises(midi.ProtectedControl, msg=f"channel {channel} control {number}"):
                    midi.smf_bytes([midi.control(0.0, channel, "probe", 0.5)])
        # The mixer's own path, where the event names panel 0.
        for number in range(0, 29):
            if number in MIXER_VOLUMES:
                continue
            with mock.patch.dict(midi.MIXER_CC, {"probe": number}):
                with self.assertRaises(midi.ProtectedControl, msg=f"mixer control {number}"):
                    midi.smf_bytes([midi.control(0.0, 0, "probe", 5)])

    def test_the_scan_has_its_own_list(self):
        self.assertEqual(sorted(midi.SCAN_PROTECTED), SCAN_NAMES)

    def test_the_scan_names_each_protected_control_in_a_file(self):
        for channel, number in SCAN_NAMES:
            found = midi.scan(by_hand([(0xB0 | (channel - 1), number, 5), (0xB0, 22, 9)]))
            self.assertEqual(found["protected"], [(channel, number)])
            self.assertIn(number, found["controls"][channel])
        clean = midi.scan(by_hand([(0xB0 | (channel - 1), number, 5) for channel, number in PLANNER_WRITES]))
        self.assertEqual(clean["protected"], [])
        seen = [(channel, number) for channel, numbers in clean["controls"].items() for number in numbers]
        self.assertEqual(sorted(seen), sorted(PLANNER_WRITES))

    def test_the_scan_counts_the_notes_that_start(self):
        found = midi.scan(by_hand([(0x90, 60, 100), (0x80, 60, 0), (0x91, 62, 100), (0x91, 62, 0), (0x92, 64, 100)]))
        self.assertEqual(found["notes"], {1: 1, 2: 1, 3: 1})

    def test_the_scan_refuses_what_it_cannot_read(self):
        good = by_hand([(0xB0, 22, 9)])
        for bad in (b"RIFF" + good[4:], good[:-3], good[:14] + b"MTrk\x00\x00\x00\x03\x00\xf0\x00", good[:20]):
            with self.assertRaises(ValueError):
                midi.scan(bad)

    def test_a_file_the_guard_missed_is_stopped_by_the_scan(self):
        planned = mock.Mock(frames=10, settings={})
        planned.name = "none"
        stray = [midi.control(0.0, LEFT, "reso_intensity", 0.5)]
        with mock.patch.object(midi, "check_wire", lambda channel, number: None), \
                mock.patch.object(plan, "events", lambda plans, starts, frames: stray):
            with self.assertRaises(midi.ProtectedControl):
                plan.control_file([planned])


class WrittenFile(unittest.TestCase):
    """The file of the synthetic plan, read back with the independent reader."""

    @classmethod
    def setUpClass(cls):
        cls.made = shared()
        cls.messages = messages_of(cls.made["data"])

    def test_every_note_that_starts_is_released(self):
        sounding = {}
        started = 0
        for tick, channel, kind, key, velocity in self.messages:
            if kind == 0x90 and velocity > 0:
                self.assertNotIn((channel, key), sounding, "a key starts twice without a release")
                sounding[(channel, key)] = tick
                started += 1
            elif kind in (0x80, 0x90):
                self.assertIn((channel, key), sounding, "a release without a start")
                self.assertGreater(tick, sounding.pop((channel, key)))
        self.assertEqual(sounding, {})
        self.assertEqual(started, self.made["manifest"]["counts"]["notes"])
        self.assertGreater(started, 0)

    def test_times_never_go_backwards(self):
        # In whole milliseconds, as the file holds them.
        times = [round(event[0] * 1000) for event in self.made["quantized"]]
        self.assertEqual(times, sorted(times))
        self.assertGreaterEqual(times[0], 0)
        for track in midi.read_messages(self.made["data"]):
            ticks = [message[0] for message in track]
            self.assertEqual(ticks, sorted(ticks))
        last = max(message[0] for message in self.messages)
        self.assertEqual(last, round(self.made["manifest"]["counts"]["seconds"] * 1000))

    def test_every_value_fits_7_bits(self):
        changes = 0
        for _, channel, kind, first, second in self.messages:
            self.assertIn(kind, (0x80, 0x90, 0xB0))
            self.assertIn(channel, (1, 2, 3))
            self.assertTrue(0 <= first <= 127 and 0 <= second <= 127, (kind, first, second))
            changes += kind == 0xB0
        self.assertEqual(changes, self.made["manifest"]["counts"]["ccs"])

    def test_no_protected_control_is_written(self):
        found = midi.scan(self.made["data"])
        self.assertEqual(found["protected"], [])
        written = {(channel, first) for _, channel, kind, first, _ in self.messages if kind == 0xB0}
        self.assertEqual(written & set(GUARD_REFUSES), set())
        self.assertEqual(written & set(SCAN_NAMES), set())
        self.assertLessEqual(written, set(PLANNER_WRITES))
        self.assertEqual(found["controls"], {channel: sorted(number for ch, number in written if ch == channel)
                                             for channel in (1, 2, 3)})

    def test_the_file_is_the_events_written_out(self):
        self.assertEqual(midi.smf_bytes(self.made["quantized"]), self.made["data"])
        self.assertEqual(self.made["data"][:14], b"MThd" + struct.pack(">IHHH", 6, 1, 4, 500))

    def test_every_control_change_leaves_as_early_as_the_notes(self):
        # A frame starts on a whole 10 ms of the file, and everything planned on it leaves
        # lead_ms before that: the control changes too, in the millisecond their plan gave them.
        lead_ms = round(self.made["plan"].settings["lead_ms"])
        self.assertEqual(lead_ms, 4)
        early = {(kind, -tick % 10) for tick, _, kind, _, _ in self.messages}
        self.assertEqual(early, {(0xB0, lead_ms), (0x90, lead_ms), (0x80, lead_ms)})

    def test_no_panel_control_lands_just_after_a_note_on_of_its_panel(self):
        self.assertEqual(midi.late_controls(self.made["quantized"]), [])
        self.assertEqual(self.made["manifest"]["counts"]["controls_just_after_their_note"], 0)
        # The same from the bytes. A mixer volume shares LEFT's channel and is no panel control.
        starts = {}
        for tick, channel, kind, _, velocity in self.messages:
            if kind == 0x90 and velocity > 0:
                starts.setdefault(channel, set()).add(tick)
        self.assertEqual(sorted(starts), [LEFT, CENTER, RIGHT])
        trailing = [(tick, channel, number) for tick, channel, kind, number, _ in self.messages
                    if kind == 0xB0 and number not in MIXER_VOLUMES
                    and any(tick - late in starts[channel] for late in range(1, 6))]
        self.assertEqual(trailing, [])

    def test_the_manifest_holds_the_clip_start_and_the_setup_patch(self):
        manifest = self.made["manifest"]
        planned = self.made["plan"]
        self.assertEqual(manifest["clips"], [dict(name="synthetic", at_s=0.6, seconds=0.62, key=planned.key,
                                                  gain_db=planned.gain_db)])
        self.assertEqual(manifest["setup"], plan.SETUP)
        self.assertEqual(sorted(manifest["setup"]), ["mixer", "panel_1", "panel_2", "panel_3"])
        self.assertNotIn("reso_intensity", manifest["setup"]["panel_1"])
        self.assertNotIn("cutoff", manifest["setup"]["panel_3"])


class SyntheticClip(unittest.TestCase):
    """The plan of the synthetic clip against what was put into the clip."""

    @classmethod
    def setUpClass(cls):
        cls.made = shared()
        cls.plan = cls.made["plan"]
        cls.voiced = (cls.plan.classes == VOICED) & ~np.isnan(cls.plan.f0)

    def tick(self, frame):
        """When a note at this frame of the clip is sent, in milliseconds of the file."""
        return (self.made["start"] + frame) * 10 - round(self.plan.settings["lead_ms"])

    def test_the_burst_is_noise_and_the_pulse_train_is_voice(self):
        classes = self.plan.classes
        burst_starts, burst_ends = (round(t * 100) for t in BURST_S)
        voice_starts, voice_ends = (round(t * 100) for t in VOICE_S)
        self.assertTrue(np.all(classes[:burst_starts] == SILENT))
        self.assertTrue(np.all(classes[burst_starts:burst_ends] == UNVOICED))
        self.assertTrue(np.all(classes[voice_starts + 1:voice_ends - 1] == VOICED))
        self.assertTrue(np.all(classes[voice_ends + 2:] == SILENT))

    def test_left_plays_one_key_through_the_voiced_stretch(self):
        expected = [(int(self.plan.voiced.keys[a]), self.tick(a), self.tick(b)) for a, b in runs(self.voiced)]
        self.assertEqual(len(expected), 1)
        self.assertEqual(notes_of(self.made["data"])[LEFT], expected)

    def test_center_holds_the_vowels_key_from_the_burst_on(self):
        held = np.zeros(self.plan.frames, int)
        held[self.voiced] = self.plan.voiced.keys[self.voiced]
        noise_only = self.plan.noise.center_on & ~self.voiced
        held[noise_only] = self.plan.noise.center_key[noise_only]
        expected = [(int(held[a]), self.tick(a), self.tick(b)) for a, b in runs(held != 0)]
        self.assertEqual(len(set(held[held != 0])), 1)
        self.assertTrue(noise_only.any())
        self.assertEqual(notes_of(self.made["data"])[CENTER], expected)
        # The noise switch goes on for the burst and off for the voice.
        switch = [second for _, channel, kind, first, second in messages_of(self.made["data"])
                  if (channel, kind, first) == (CENTER, 0xB0, 92)]
        self.assertEqual(switch, [127, 0])

    def test_right_plays_a_key_cluster_for_each_kind_of_noise_in_the_burst(self):
        noise = self.plan.noise
        expected = []
        for kind in sorted({noise.kind[i] for i in np.where(noise.right_on)[0]}):
            of_kind = noise.right_on & np.array([found == kind for found in noise.kind])
            for a, b in runs(of_kind):
                expected += [(key, self.tick(a), self.tick(b)) for key in laws.NOISE_KINDS[kind]["keys"]]
        self.assertTrue(expected)
        self.assertEqual(notes_of(self.made["data"])[RIGHT], sorted(expected))
        self.assertTrue(np.all(noise.right_on[self.plan.classes == UNVOICED]))

    def test_the_voiced_bands_follow_the_resonances_within_a_tenth_of_an_octave(self):
        fit = self.plan.voiced
        # The first and last three frames are left out: their windows reach past the pulse train.
        frames = np.where(self.voiced)[0][3:-3]
        share = (frames * 0.010 - VOICE_S[0]) / (VOICE_S[1] - VOICE_S[0])
        left = np.array([[left_hz(knob) for knob in fit.left_knobs[i]] for i in frames])
        center = np.array([[center_hz(band, fit.center_knobs[i][band]) for band in range(3)] for i in frames])
        # LEFT carries the first resonance, CENTER the second and the third.
        for bands, ends in ((left, RESONANCES_HZ[0]), (center, RESONANCES_HZ[1]), (center, RESONANCES_HZ[2])):
            wanted = glide(ends, share)
            nearest = np.min(np.abs(np.log2(bands / wanted[:, None])), axis=1)
            self.assertLess(nearest.max(), 0.1, f"octaves off the resonance gliding {ends}")

    def test_the_pitch_follows_the_pulse_train_within_10_cents(self):
        # The first and last three frames are left out: their windows reach past the pulse train.
        frames = np.where(self.voiced)[0][3:-3]
        share = (frames * 0.010 - VOICE_S[0]) / (VOICE_S[1] - VOICE_S[0])
        cents = 1200 * np.abs(np.log2(self.plan.f0[frames] / glide(PITCH_HZ, share)))
        self.assertLess(cents.max(), 10.0)


class HissClip(unittest.TestCase):
    """The plan of the clip with hiss in it: noise laid over the voice where the hiss is, and noise
    alone where the voice has stopped and the pitch tracker still calls the frame voiced."""

    @classmethod
    def setUpClass(cls):
        cls.made = shared_hiss()
        cls.plan = cls.made["plan"]
        # What the pitch tracker alone makes of each frame, before the hiss rule.
        cls.tracker = classify(front_end(hiss_clip(), SAMPLE_RATE, cls.plan.settings["bridge"]))

    def tick(self, frame):
        """When a note at this frame of the clip is sent, in milliseconds of the file."""
        return (self.made["start"] + frame) * 10 - round(self.plan.settings["lead_ms"])

    def test_noise_over_a_voice_gets_overlay_frames(self):
        planned = self.plan
        over = planned.noise_over
        hiss_starts, hiss_ends = (round(t * 100) for t in HISS_OVER_S)
        # Every frame wholly under the hiss is marked, and no frame clear of it.
        self.assertTrue(np.all(over[hiss_starts + 1:hiss_ends - 1]))
        self.assertFalse(np.any(over[:hiss_starts - 1]))
        self.assertFalse(np.any(over[hiss_ends + 1:]))
        # A marked frame stays voiced and gets RIGHT's noise on top, with a level and a volume.
        marked = np.where(over)[0]
        self.assertTrue(np.all(self.tracker[marked] == VOICED))
        self.assertTrue(np.all(planned.classes[marked] == VOICED))
        self.assertTrue(np.all(planned.noise.right_on[marked]))
        self.assertTrue(np.all(np.isfinite(planned.noise.right_level_db[marked])))
        self.assertTrue(np.all(planned.mixer[RIGHT][marked] >= 4))
        self.assertTrue(np.all(planned.mixer[LEFT][marked] >= 4))
        # In the file RIGHT's key cluster sounds through those frames while LEFT's key holds.
        notes = notes_of(self.made["data"])
        first, last = self.tick(marked[0]), self.tick(marked[-1] + 1)
        cluster = sorted(key for key, starts, ends in notes[RIGHT] if (starts, ends) == (first, last))
        self.assertEqual(cluster, sorted(laws.NOISE_KINDS[planned.noise.kind[marked[0]]]["keys"]))
        self.assertEqual(len([key for key, starts, ends in notes[LEFT] if starts < first and ends > last]), 1)
        described = [line for line in plan.describe(planned) if "noise over the voice" in line]
        self.assertEqual(len(described), 1)
        self.assertTrue(described[0].startswith(f"{marked[0] * 10:4d}-{(marked[-1] + 1) * 10:4d} ms noise over"))

    def test_a_voiced_frame_with_an_aperiodic_low_band_becomes_noise_alone(self):
        planned = self.plan
        # The frame just after the voice is cut off: the noise is there and the voice is not.
        after_the_voice = round(HISS_VOICE_S[1] * 100)
        self.assertEqual(list(np.where(planned.noise_alone)[0]), [after_the_voice])
        # The tracker's 40 ms window still calls it voiced, and its low band is not periodic.
        self.assertEqual(self.tracker[after_the_voice], VOICED)
        limit = planned.settings["alone_low_per"]
        self.assertLess(planned.periodic_low[after_the_voice], limit)
        # The three frames of voice before it are periodic and stay voiced.
        before = slice(after_the_voice - 3, after_the_voice)
        self.assertGreater(planned.periodic_low[before].min(), limit)
        self.assertTrue(np.all(planned.classes[before] == VOICED))
        # The plan makes the frame noise: classed UNVOICED, noise sounding, LEFT's key released.
        self.assertEqual(planned.classes[after_the_voice], UNVOICED)
        self.assertTrue(planned.noise.right_on[after_the_voice] or planned.noise.center_on[after_the_voice])
        self.assertEqual([ends for _, _, ends in notes_of(self.made["data"])[LEFT]], [self.tick(after_the_voice)])
        described = [line for line in plan.describe(planned) if "noise alone, was voiced" in line]
        self.assertEqual(len(described), 1)

    def test_the_file_of_the_hiss_clip_passes_both_checks(self):
        self.assertEqual(midi.scan(self.made["data"])["protected"], [])
        self.assertEqual(midi.late_controls(self.made["quantized"]), [])
        self.assertEqual(midi.smf_bytes(self.made["quantized"]), self.made["data"])


def flat(levels_db):
    """Band levels, (frames, bands), with every grid band of a frame at that frame's level."""
    return np.tile(np.asarray(levels_db, float)[:, None], (1, len(laws.GRID)))


def classes_of(letters):
    """Frame classes from a word of V (voiced), U (unvoiced) and S (silent)."""
    return np.array([{"V": VOICED, "U": UNVOICED, "S": SILENT}[letter] for letter in letters])


class NoiseAloneRule(unittest.TestCase):
    """hiss.noise_alone() on handmade frames. Every frame's bands are level at 0 dB, so every
    voiced frame is loud enough to be looked at unless a test says otherwise."""

    def alone(self, letters, aperiodic=(), low_db=40.0, periodic_top=1.0, levels_db=None):
        """The frames made noise alone, as a word of 1 and 0. aperiodic: the frames whose low band
        is not periodic. low_db: the low band's level, over the hiss by default."""
        classes = classes_of(letters)
        count = len(classes)
        periodic_low = np.ones(count)
        periodic_low[list(aperiodic)] = 0.2
        target = flat(np.zeros(count) if levels_db is None else levels_db)
        found = hiss.noise_alone(classes, np.full(count, float(low_db)), target, periodic_low,
                                 np.full(count, float(periodic_top)), HISS_SETTINGS)
        return "".join("1" if frame else "0" for frame in found)

    def test_a_run_of_two_aperiodic_frames_becomes_noise_alone(self):
        self.assertEqual(self.alone("VVVVVVVV", aperiodic=(3, 4)), "00011000")

    def test_one_aperiodic_frame_inside_a_voice_stays_voiced(self):
        self.assertEqual(self.alone("VVVVVVV", aperiodic=(3,)), "0000000")

    def test_one_aperiodic_frame_at_the_edge_of_a_voice_becomes_noise_alone(self):
        self.assertEqual(self.alone("VVVVS", aperiodic=(3,)), "00010")
        self.assertEqual(self.alone("UVVVV", aperiodic=(1,)), "01000")
        self.assertEqual(self.alone("VVVV", aperiodic=(3,)), "0001")
        self.assertEqual(self.alone("VVVV", aperiodic=(0,)), "1000")

    def test_one_or_two_voiced_frames_left_beside_a_moved_frame_go_with_it(self):
        self.assertEqual(self.alone("SVVVVVS", aperiodic=(2, 3)), "0111110")
        # Three frames are a voice and stay.
        self.assertEqual(self.alone("SVVVVVS", aperiodic=(1, 2)), "0110000")

    def test_a_frame_too_quiet_up_high_is_not_looked_at(self):
        # A frame's hiss is its 18 bands from 1500 Hz up, and the loudest frame counts all 34. So
        # hiss within 30 dB of the loudest frame is a frame less than 27.2 dB under it.
        self.assertEqual([int(np.sum(laws.GRID >= hz)) for hz in (0.0, HISS_SETTINGS["hiss_lo_hz"])], [34, 18])
        too_quiet = [0.0, 0.0, 0.0, -28.0, -28.0, 0.0, 0.0, 0.0]
        self.assertEqual(self.alone("VVVVVVVV", aperiodic=(3, 4), levels_db=too_quiet), "00000000")
        loud_enough = [0.0, 0.0, 0.0, -27.0, -27.0, 0.0, 0.0, 0.0]
        self.assertEqual(self.alone("VVVVVVVV", aperiodic=(3, 4), levels_db=loud_enough), "00011000")

    def test_hiss_well_over_the_low_band_with_no_clear_period_becomes_noise_alone(self):
        # Every frame's low band is periodic here. The hiss must stand 6 dB over the low band and
        # the top band's envelope must read under 0.7.
        hiss_db = float(hiss.level_db(flat([0.0]), HISS_SETTINGS["hiss_lo_hz"])[0])
        self.assertEqual(self.alone("VVVVVVVV", low_db=hiss_db - 6.5, periodic_top=0.69), "11111111")
        self.assertEqual(self.alone("VVVVVVVV", low_db=hiss_db - 5.5, periodic_top=0.69), "00000000")
        self.assertEqual(self.alone("VVVVVVVV", low_db=hiss_db - 6.5, periodic_top=0.7), "00000000")


class OverlayRule(unittest.TestCase):
    """hiss.overlay_frames() and hiss.lay_over() on handmade frames."""

    def over(self, letters, clip_over_fit_db, right_on=(), no_pitch=(), levels_db=None):
        """The frames marked for an overlay, as a word of 1 and 0. clip_over_fit_db: how far each
        frame's clip stands over the voiced fit, the same in every band."""
        classes = classes_of(letters)
        count = len(classes)
        levels = np.zeros(count) if levels_db is None else np.asarray(levels_db, float)
        fit_power = 10 ** (flat(levels - np.asarray(clip_over_fit_db, float)) / 10)
        has_pitch = np.ones(count, bool)
        has_pitch[list(no_pitch)] = False
        sounding = np.zeros(count, bool)
        sounding[list(right_on)] = True
        found = hiss.overlay_frames(classes, has_pitch, flat(levels), fit_power, sounding, HISS_SETTINGS)
        return "".join("1" if frame else "0" for frame in found)

    def test_a_run_of_two_frames_8_db_over_the_fit_is_marked(self):
        self.assertEqual(self.over("VVVVVV", [0, 0, 8.5, 8.5, 0, 0]), "001100")
        self.assertEqual(self.over("VVVVVV", [0, 0, 7.5, 7.5, 0, 0]), "000000")

    def test_one_frame_alone_inside_a_voice_is_dropped(self):
        self.assertEqual(self.over("VVVVVV", [0, 0, 20.0, 0, 0, 0]), "000000")
        self.assertEqual(self.over("UVVVVV", [0, 20.0, 0, 0, 0, 0]), "000000")

    def test_one_frame_beside_a_noise_stretch_where_right_sounds_is_kept(self):
        self.assertEqual(self.over("UVVVVV", [0, 20.0, 0, 0, 0, 0], right_on=(0,)), "010000")
        self.assertEqual(self.over("VVVVVU", [0, 0, 0, 0, 20.0, 0], right_on=(5,)), "000010")

    def test_a_frame_with_no_pitch_or_too_quiet_up_high_is_not_marked(self):
        self.assertEqual(self.over("VVVVVV", [0, 0, 20.0, 20.0, 0, 0], no_pitch=(2, 3)), "000000")
        self.assertEqual(self.over("VVUUVV", [0, 0, 20.0, 20.0, 0, 0]), "000000")
        # The rule reads a frame's 8 bands from 5 kHz up, and the loudest frame counts all 34. So
        # within 30 dB of the loudest frame is a frame less than 23.7 dB under it.
        self.assertEqual(int(np.sum(laws.GRID >= HISS_SETTINGS["overlay_trig_hz"])), 8)
        self.assertEqual(self.over("VVVVVV", [0, 0, 20.0, 20.0, 0, 0], levels_db=[0, 0, -24.0, -24.0, 0, 0]), "000000")
        self.assertEqual(self.over("VVVVVV", [0, 0, 20.0, 20.0, 0, 0], levels_db=[0, 0, -23.0, -23.0, 0, 0]), "001100")

    def handmade_fit(self, frames, right_frames):
        """A NoiseFit with RIGHT sounding in some frames: banked, level -20 dB, model flat at -50 dB."""
        fit = noise.NoiseFit(
            right_knobs=np.full((frames, 3), np.nan), right_level_db=np.full(frames, np.nan),
            center_knobs=np.full((frames, 3), np.nan), center_level_db=np.full(frames, np.nan),
            center_key=np.zeros(frames, int), right_on=np.zeros(frames, bool), center_on=np.zeros(frames, bool),
            model_db=np.full((frames, len(laws.GRID)), -200.0),
            right_model_db=np.full((frames, len(laws.GRID)), -200.0),
            center_model_db=np.full((frames, len(laws.GRID)), -200.0), target_db=np.zeros((frames, len(laws.GRID))),
            error_db=np.full(frames, np.nan), kind=[None] * frames, shape=[None] * frames, splits=[],
            settings=dict(NOISE_SETTINGS))
        for i in right_frames:
            fit.right_knobs[i] = [0.3, 0.5, 0.7]
            fit.right_level_db[i] = -20.0
            fit.right_model_db[i] = -50.0
            fit.model_db[i] = -50.0
            fit.error_db[i] = 3.0
            fit.kind[i] = "hi3_saw4"
            fit.shape[i] = "bank"
            fit.right_on[i] = True
        return fit

    def test_an_overlay_beside_a_noise_stretch_keeps_its_kind_and_bands_at_its_own_level(self):
        classes = classes_of("UVVV")
        marked = np.array([False, True, True, False])
        # The clip holds -40 dB a band in one marked frame and -46 dB in the other. The voiced fit
        # gives nothing, so all of it is left over.
        target = flat([-60.0, -40.0, -46.0, -40.0])
        fit = self.handmade_fit(4, right_frames=(0,))
        hiss.lay_over(fit, marked, target, np.zeros((4, len(laws.GRID))), classes, 0.0, laws.noise_sources(),
                      HISS_SETTINGS)
        self.assertEqual(list(fit.right_on), [True, True, True, False])
        for i in (1, 2):
            self.assertEqual((fit.kind[i], fit.shape[i]), ("hi3_saw4", "bank"))
            self.assertEqual(list(fit.right_knobs[i]), [0.3, 0.5, 0.7])
        # The stretch's noise at level -20 dB gives -50 dB a band, so -40 dB a band asks -10 dB.
        self.assertAlmostEqual(fit.right_level_db[1], -10.0, places=9)
        self.assertAlmostEqual(fit.right_level_db[2], -16.0, places=9)
        np.testing.assert_allclose(fit.right_model_db[1], -40.0, atol=1e-9)
        np.testing.assert_allclose(fit.model_db[2], -46.0, atol=1e-9)
        self.assertTrue(np.isnan(fit.right_level_db[3]))

    def test_an_overlay_asks_no_more_than_the_mixer_can_give(self):
        classes = classes_of("UVV")
        marked = np.array([False, True, True])
        fit = self.handmade_fit(3, right_frames=(0,))
        # Under a common gain of +40 dB the mixer's top comes 40 dB down, under what the clip asks.
        hiss.lay_over(fit, marked, flat([-60.0, -40.0, -40.0]), np.zeros((3, len(laws.GRID))), classes, 40.0,
                      laws.noise_sources(), HISS_SETTINGS)
        top = laws.vol_db(90) - laws.vol_db(laws.REF_CC) - 40.0
        self.assertLess(top, -10.0)
        self.assertEqual(list(fit.right_level_db[1:]), [top, top])


def wav_24_bit(steps):
    """The bytes of a one-channel 24-bit WAV file that holds 16-bit steps moved up 8 bits. Built
    by hand: scipy writes no 24-bit file."""
    body = b"".join(struct.pack("<i", int(step) << 8)[:3] for step in steps)
    form = struct.pack("<IHHIIHH", 16, 1, 1, SAMPLE_RATE, SAMPLE_RATE * 3, 3, 24)
    return (b"RIFF" + struct.pack("<I", 36 + len(body)) + b"WAVEfmt " + form
            + b"data" + struct.pack("<I", len(body)) + body)


class CommandLine(unittest.TestCase):
    """From WAV files on disk to the control file and its manifest."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = folder.name
        # The synthetic clip in whole 16-bit steps, as a file holds it.
        self.steps = np.round(synthetic_clip() * 32768.0).astype(np.int16)

    def clip_file(self, name, samples, rate=SAMPLE_RATE):
        path = os.path.join(self.folder, name)
        wavfile.write(path, rate, samples)
        return path

    def run_it(self, arguments):
        """What the command printed, what it complained of, and what it handed to exit: None when
        it ran to its end."""
        printed = io.StringIO()
        complaints = io.StringIO()
        ended = None
        with contextlib.redirect_stdout(printed), contextlib.redirect_stderr(complaints):
            try:
                command_line.main(arguments)
            except SystemExit as stop:
                ended = stop.code
        return printed.getvalue(), complaints.getvalue(), ended

    def test_a_16_bit_clip_gives_the_file_and_manifest_its_plan_gives(self):
        out = os.path.join(self.folder, "out.mid")
        printed, _, ended = self.run_it([self.clip_file("synthetic.wav", self.steps), "--out", out])
        self.assertIsNone(ended)
        with open(out, "rb") as file:
            data = file.read()
        self.assertEqual(data, shared()["data"])
        with open(os.path.join(self.folder, "out.json")) as file:
            self.assertEqual(json.load(file), json.loads(json.dumps(shared()["manifest"])))
        self.assertIn(hashlib.sha256(data).hexdigest(), printed)
        # Both counts are read back from what was written, and neither is a fixed word.
        self.assertIn("protected controls written: 0 | controls that trail a note of their panel: 0", printed)

    def test_24_and_32_bit_samples_read_as_the_16_bit_clip_they_hold(self):
        narrow, rate = command_line.read_clip(self.clip_file("narrow.wav", self.steps))
        self.assertEqual(rate, SAMPLE_RATE)
        np.testing.assert_array_equal(narrow, synthetic_clip())
        wide, _ = command_line.read_clip(self.clip_file("wide.wav", self.steps.astype(np.int32) * 65536))
        np.testing.assert_array_equal(wide, narrow)
        middle_path = os.path.join(self.folder, "middle.wav")
        with open(middle_path, "wb") as file:
            file.write(wav_24_bit(self.steps))
        middle, _ = command_line.read_clip(middle_path)
        np.testing.assert_array_equal(middle, narrow)

    def test_an_8_bit_file_is_refused(self):
        with self.assertRaisesRegex(ValueError, "uint8"):
            command_line.read_clip(self.clip_file("eight.wav", np.full(480, 128, np.uint8)))

    def test_every_clip_is_read_before_the_first_is_planned(self):
        good = self.clip_file("good.wav", self.steps)
        slow = self.clip_file("slow.wav", np.zeros(441, np.int16), rate=44100)
        planned_early = AssertionError("a clip was planned before every clip had been read")
        with mock.patch.object(plan, "plan_clip", side_effect=planned_early):
            _, _, ended = self.run_it([good, slow, "--out", os.path.join(self.folder, "out.mid")])
        self.assertIn("44100", str(ended))
        self.assertEqual(sorted(os.listdir(self.folder)), ["good.wav", "slow.wav"])

    def test_a_missing_output_folder_is_refused_before_a_clip_is_read(self):
        missing_clip = os.path.join(self.folder, "no-such-clip.wav")
        _, complaints, ended = self.run_it([missing_clip, "--out", os.path.join(self.folder, "nowhere", "out.mid")])
        self.assertEqual(ended, 2)
        self.assertIn("nowhere", complaints)
        self.assertIn("does not exist", complaints)

    def phrase_run(self, clip, planned, meanwhile=lambda: None):
        """The phrase file a clip gives, as its bytes, and what the command printed. The planning
        itself is taken out: `planned` stands for what it finds, and `meanwhile` happens during it."""
        def plan_it(samples, *_, **__):
            self.asked_for = samples
            meanwhile()
            return planned

        out = os.path.join(self.folder, "Burst and vowel.phrase.json")
        with mock.patch.object(plan, "plan_clip", side_effect=plan_it):
            printed, _, ended = self.run_it([clip, "--out", out, "--says", " a burst and a vowel "])
        self.assertIsNone(ended)
        with open(out, "rb") as file:
            return file.read(), printed

    def test_a_clip_gives_the_phrase_file_of_its_plan(self):
        clip = self.clip_file("a private name.wav", self.steps)
        data, printed = self.phrase_run(clip, shared()["plan"])
        np.testing.assert_array_equal(self.asked_for, synthetic_clip())
        with open(clip, "rb") as file:
            source = hashlib.sha256(file.read()).hexdigest()[:16]
        expected = phrase.phrase(shared()["plan"], "a burst and a vowel",
                                 f"scripts/measure/planned_speech, from a recording (sha256 {source})")
        self.assertEqual(data.decode("utf-8"), phrase.text(expected))
        # The recording is known by its hash. Its name may be private and stays out.
        self.assertNotIn(b"private", data)
        # Nothing else is written: no control file, no manifest.
        self.assertEqual(sorted(os.listdir(self.folder)), ["Burst and vowel.phrase.json", "a private name.wav"])
        self.assertIn(f"0.51 s, home key 59, 2 noises | sha256 {hashlib.sha256(data).hexdigest()}", printed)
        self.assertIn("by the name Burst and vowel\n", printed)
        self.assertNotIn("than the synth can bend", printed)

    def test_a_phrase_names_the_recording_that_was_read(self):
        # Planning takes minutes, and the file may be recorded over while it goes on.
        clip = self.clip_file("clip.wav", self.steps)
        with open(clip, "rb") as file:
            read = hashlib.sha256(file.read()).hexdigest()[:16]
        data, _ = self.phrase_run(clip, shared()["plan"], lambda: self.clip_file("clip.wav", self.steps[::-1]))
        self.assertIn(f"(sha256 {read})", json.loads(data)["made_by"])

    def test_what_makes_no_phrase_is_refused_before_a_clip_is_planned(self):
        clip = self.clip_file("clip.wav", self.steps)
        long = self.clip_file("long.wav", np.zeros(30 * SAMPLE_RATE + 1, np.int16))
        good, bad, unnamed, taken, control_file = (
            os.path.join(self.folder, name)
            for name in ("Good.phrase.json", "What?.phrase.json", ".phrase.json", "Black cat.phrase.json", "out.mid"))
        cases = [
            ([clip, "--out", good], "a phrase needs --says"),
            ([clip, "--out", good, "--says", "  "], "a phrase needs --says"),
            ([clip, clip, "--out", good, "--says", "words"], "a phrase holds one clip"),
            ([clip, "--out", taken, "--says", "words"], "the app has its own phrase named 'Black cat'"),
            ([clip, "--out", bad, "--says", "words"], "cannot take the name 'What?'"),
            ([clip, "--out", unnamed, "--says", "words"], "cannot take the name ''"),
            ([clip, "--out", control_file, "--says", "words"], "--says goes with a phrase"),
            ([long, "--out", good, "--says", "words"], "a phrase holds 30 s at most"),
        ]
        with mock.patch.object(plan, "plan_clip", side_effect=AssertionError("the clip was planned")):
            for arguments, why in cases:
                with self.subTest(why=why, arguments=arguments[1:]):
                    _, complaints, ended = self.run_it(arguments)
                    self.assertIn(why, complaints + str(ended))
        self.assertEqual(sorted(os.listdir(self.folder)), ["clip.wav", "long.wav"])

    def test_a_clip_of_thirty_seconds_is_not_too_long_for_a_phrase(self):
        # Voice from the first frame to the last leaves no room for the quiet frames before it.
        voiced = np.where(shared()["plan"].classes == VOICED)[0]
        planned = part_of(shared()["plan"], np.resize(voiced, phrase.MAX_FRAMES))
        clip = self.clip_file("thirty.wav", np.zeros(30 * SAMPLE_RATE, np.int16))
        data, _ = self.phrase_run(clip, planned)
        self.assertEqual(len(self.asked_for), 30 * SAMPLE_RATE)
        self.assertEqual(json.loads(data)["frames"]["class"], [VOICED] * phrase.MAX_FRAMES)

    def test_pitch_the_synth_cannot_bend_to_is_told(self):
        f0 = shared()["plan"].f0.copy()
        f0[10:12] *= 2 ** (15 / 12)
        clip = self.clip_file("clip.wav", self.steps)
        data, printed = self.phrase_run(clip, dataclasses.replace(shared()["plan"], f0=f0))
        bends = [bend for bend in json.loads(data)["frames"]["left"]["bend"] if bend is not None]
        past = sum(abs(bend) > 7.9 for bend in bends)
        self.assertTrue(0 < past < len(bends), past)
        self.assertIn(f"than the synth can bend in {past} frames, and stays at 7.9 semitones there", printed)


CORE = os.path.join(HERE, "..", "..", "crates", "ps3300-core")
CARRIED_PHRASES = [os.path.join(CORE, "src", "phrases", name + ".phrase.json")
                   for name in ("Black cat", "Fresh bread", "Row your boat", "Wash the cup")]
# What the exporter makes of the synthetic clip, kept for the app's own test in
# crates/ps3300-core/tests/phrase_exporter.rs. When the exporter changes on purpose, write
# phrase.text(kept_phrase()) there again.
KEPT_PHRASE = os.path.join(CORE, "tests", "fixtures", "phrase-synthetic.phrase.json")


def kept_phrase():
    return phrase.phrase(shared()["plan"], "a burst and a vowel",
                         "scripts/measure/test_planned_speech.py, from its synthetic clip")


def names_in(value):
    """The field names of a parsed JSON value, nested as they are. A list stands for its first entry."""
    if isinstance(value, list):
        value = value[0] if value else None
    return {name: names_in(part) for name, part in value.items()} if isinstance(value, dict) else None


# The parts of a phrase file that hold control values.
IN_STEPS = ("volume", "bands", "depth")


def apart(kept, made, where="", steps=0):
    """Where two parsed phrase files differ. A control value may be one step off and a number with a
    fraction a ten-thousandth, which is room for a library that rounds the last bit another way. Any
    other whole number, a key or the end of a range, has to be the same."""
    if type(kept) is not type(made):
        return [f"{where}: {kept!r}, made {made!r}"]
    if isinstance(kept, dict) or isinstance(kept, list):
        pairs = kept.items() if isinstance(kept, dict) else enumerate(kept)
        if len(kept) != len(made) or (isinstance(kept, dict) and kept.keys() != made.keys()):
            return [f"{where}: other entries"]
        return [line for name, part in pairs
                for line in apart(part, made[name], f"{where}/{name}", 1 if name in IN_STEPS else steps)]
    if isinstance(kept, float):
        same = math.isclose(kept, made, rel_tol=1e-4, abs_tol=1e-4)
    elif isinstance(kept, int) and not isinstance(kept, bool):
        same = abs(kept - made) <= steps
    else:
        same = kept == made
    return [] if same else [f"{where}: {kept!r}, made {made!r}"]


def part_of(planned, frames):
    """These frames of a plan, by number, as if the clip had held no others."""
    def cut(value):
        if not isinstance(value, (list, np.ndarray)) or len(value) != planned.frames:
            return value
        return value[np.array(frames)] if isinstance(value, np.ndarray) else [value[i] for i in frames]

    def every_field(holder):
        return dataclasses.replace(holder, **{f.name: cut(getattr(holder, f.name)) for f in dataclasses.fields(holder)})

    return dataclasses.replace(every_field(planned), frames=len(frames), voiced=every_field(planned.voiced),
                               noise=every_field(planned.noise),
                               mixer={panel: cut(volume) for panel, volume in planned.mixer.items()})


class PhraseFile(unittest.TestCase):
    """A plan as the phrase file the app plays from a key."""

    def test_it_has_the_fields_the_patch_and_the_laws_of_the_phrases_the_app_carries(self):
        made = json.loads(phrase.text(kept_phrase()))
        for path in CARRIED_PHRASES:
            with open(path) as file:
                carried = json.load(file)
            self.assertEqual(names_in(made), names_in(carried), path)
            for part in ("format", "version", "patch", "laws"):
                self.assertEqual(apart(carried[part], made[part]), [], part)

    def test_the_file_the_apps_test_reads_is_what_is_written(self):
        with open(KEPT_PHRASE) as file:
            kept = json.load(file)
        self.assertEqual(apart(kept, json.loads(phrase.text(kept_phrase()))), [])

    def test_its_limits_are_the_ones_the_app_checks(self):
        with open(os.path.join(CORE, "src", "phrase.rs")) as file:
            source = file.read()
        mine = dict(PHRASE_FORMAT=phrase.FORMAT, PHRASE_VERSION=phrase.VERSION, PHRASE_EXTENSION=phrase.EXTENSION,
                    MAX_FRAMES=phrase.MAX_FRAMES, NAME_MAX=phrase.NAME_MAX, TUNE_ST=phrase.TUNE_ST,
                    FRAME_S=phrase.FRAME_MS / 1000)
        apps = {name: json.loads(re.search(rf"^pub const {name}: [^=]+ = ([^;]+);", source, re.M).group(1))
                for name in mine}
        self.assertEqual(mine, apps)

    def test_the_table_holds_the_plan_frame_by_frame(self):
        # One clip opens with noise on RIGHT and CENTER. The other opens with the voice, and has
        # RIGHT's noise over the voice and after it.
        for planned, first in ((shared()["plan"], 3), (shared_hiss()["plan"], 3)):
            file = phrase.phrase(planned)
            table = file["frames"]
            left, center, right = table["left"], table["center"], table["right"]
            frames = range(first, first + 51)
            voiced = planned.classes == VOICED
            noisy = planned.noise.center_on

            fit = planned.voiced

            def steps(knobs):
                return [midi.to_cc("reso_1", knob) for knob in knobs]

            def where_voiced(value):
                return [value(i) if voiced[i] else None for i in frames]

            with self.subTest(clip=planned.name):
                self.assertEqual(table["class"], [planned.classes[i] for i in frames])
                for panel, columns in ((LEFT, left), (CENTER, center)):
                    self.assertEqual(columns["volume"], [int(np.nan_to_num(planned.mixer[panel][i])) for i in frames])
                self.assertEqual(left["bands"], where_voiced(lambda i: steps(fit.left_knobs[i])))
                self.assertEqual(center["mode"], [1 if voiced[i] else 2 if noisy[i] else 0 for i in frames])
                self.assertEqual(center["bands"], [steps((fit if voiced[i] else planned.noise).center_knobs[i])
                                                   if voiced[i] or noisy[i] else None for i in frames])
                self.assertEqual(left["corner_hz"], where_voiced(lambda i: round(float(fit.left_corner_hz[i]), 2)))
                self.assertEqual(center["corner_hz"], where_voiced(lambda i: round(float(fit.center_corner_hz[i]), 2)))
                # RIGHT's noise is named by its keys, and its volume stands wherever the noise does.
                on = planned.noise.right_on
                self.assertEqual([None if n is None else file["noises"][n]["keys"] for n in right["noise"]],
                                 [laws.NOISE_KINDS[planned.noise.kind[i]]["keys"] if on[i] else None for i in frames])
                self.assertEqual([right["volume"][i - first] for i in frames if on[i]],
                                 [planned.mixer[RIGHT][i] for i in frames if on[i]])
                # On the home key the phrase sounds within half a semitone of the recording.
                home_hz = 440.0 * 2 ** ((file["key"] - 81) / 12)
                off = [12 * math.log2(planned.f0[i] / home_hz) - left["bend"][i - first] for i in frames if voiced[i]]
                self.assertLess(max(off) - min(off), 1e-5)
                self.assertLessEqual(abs(off[0]), 0.5)
                self.assertEqual([center["bend"][i - first] for i in frames if voiced[i]],
                                 [left["bend"][i - first] for i in frames if voiced[i]])

    def test_a_clip_cut_close_to_its_voice_starts_with_quiet_frames(self):
        # A press sends CENTER's note at the first frame, and the voice may open two frames on.
        whole = kept_phrase()["frames"]
        table = phrase.phrase(part_of(shared()["plan"], range(10, 62)))["frames"]
        self.assertEqual(table["class"], [SILENT, SILENT] + whole["class"][7:])
        quiet = dict(volume=0, mode=0)
        for part in ("left", "center"):
            self.assertEqual(table[part], {name: [quiet.get(name)] * 2 + column[7:]
                                           for name, column in whole[part].items()})
        self.assertEqual(table["right"]["noise"][:4], [None, None, 0, None])
        self.assertEqual(table["right"]["volume"], [whole["right"]["volume"][7]] * 2 + whole["right"]["volume"][7:])
        self.assertEqual({len(column) for part in ("left", "center", "right") for column in table[part].values()}, {46})

    def test_the_quiet_frames_never_make_a_phrase_too_long(self):
        # 40 frames of voice, which could use two quiet ones before them.
        planned = part_of(shared()["plan"], range(10, 50))
        for most, quiet in ((40, 0), (41, 1), (42, 2), (43, 2)):
            with self.subTest(most=most), mock.patch.object(phrase, "MAX_FRAMES", most):
                table = phrase.phrase(planned)["frames"]
                self.assertEqual(table["class"], [SILENT] * quiet + [VOICED] * 40)
                self.assertEqual({len(column) for part in ("left", "center", "right")
                                  for column in table[part].values()}, {quiet + 40})

    def test_a_noise_past_the_resonators_holds_the_bands_that_come_next(self):
        # One stretch: through the resonators, past them, through them again, and past them to its end.
        knobs = np.full((6, 3), np.nan)
        knobs[1], knobs[3] = [0.1, 0.2, 0.3], [0.5, 0.6, 0.7]
        fit = types.SimpleNamespace(right_on=np.array([False, True, True, True, True, False]), right_knobs=knobs,
                                    kind=[None, *["lo3_saw4"] * 4, None],
                                    shape=[None, "bank", "flat", "bank", "flat", None])
        kinds, which, shaped, bands = phrase._right_columns(fit, 6)
        self.assertEqual((kinds, which), (["lo3_saw4"], [None, 0, 0, 0, 0, None]))
        self.assertEqual(shaped, [False, True, False, True, False, False])
        self.assertEqual(bands, [None, [13, 25, 38], [64, 76, 89], [64, 76, 89], [64, 76, 89], None])

    def test_the_key_stands_for_the_middle_of_the_pitch(self):
        def middle(*semitones):
            return 12 * math.log2(phrase.middle_pitch(100.0 * 2 ** (np.array(semitones) / 12)) / 100.0)

        self.assertAlmostEqual(middle(-3, 0, 0, 5), 0.0)
        # 10 semitones up is 2.1 more than the tune knobs reach, so the middle moves up by that.
        self.assertAlmostEqual(middle(0, 0, 0, 10), 2.1)
        self.assertAlmostEqual(middle(0, 0, 0, -10), -2.1)
        # A movement wider than both reaches is centred.
        self.assertAlmostEqual(middle(0, 0, 0, 20), 10.0)

    def test_RIGHTs_volume_is_in_place_before_the_next_noise(self):
        silent = math.nan
        volume = np.array([silent, silent, 10, 12, silent, silent, silent, silent, 20, silent])
        self.assertEqual(phrase._filled_level(volume), [10, 10, 10, 12, 14, 16, 18, 20, 20, 20])
        self.assertEqual(phrase._filled_level(np.full(3, silent)), [0, 0, 0])

    def test_a_plan_that_makes_no_phrase_is_refused(self):
        planned = shared()["plan"]
        voiceless = dataclasses.replace(planned, classes=np.full(planned.frames, UNVOICED))
        for lacking, why in ((dataclasses.replace(planned, noise=None), "needs the plan's voice and its noise"),
                             (dataclasses.replace(planned, voiced=None), "needs the plan's voice and its noise"),
                             (voiceless, "needs a voice to put on the key")):
            with self.subTest(why=why), self.assertRaisesRegex(ValueError, why):
                phrase.phrase(lacking)
        with mock.patch.object(phrase, "MAX_FRAMES", 51):
            phrase.phrase(planned)
        with mock.patch.object(phrase, "MAX_FRAMES", 50):
            with self.assertRaisesRegex(ValueError, "51 frames, .* 50 at most"):
                phrase.phrase(planned)

    def test_a_value_that_is_no_number_is_refused(self):
        file = kept_phrase()
        file["frames"]["left"]["corner_hz"][10] = math.nan
        with self.assertRaises(ValueError):
            phrase.text(file)

    def test_only_a_name_the_app_takes_is_taken(self):
        for name in ("Night train", "a-b_9", "x" * 40):
            self.assertEqual(phrase.name_in(pathlib.Path("folder", name + ".phrase.json")), name)
        for name in ("", " ", " lead", "trail ", "What?", "Caf\u00e9", "one.two", "x" * 41):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "the app cannot take the name"):
                phrase.name_in(pathlib.Path("folder", name + ".phrase.json"))

    def test_the_names_of_the_phrases_the_app_carries_are_refused(self):
        # The app plays its own phrase by such a name and not the file.
        folder = pathlib.Path(CORE, "src", "phrases")
        carried = sorted(path.name.removesuffix(".phrase.json") for path in folder.glob("*.phrase.json"))
        self.assertEqual(sorted(phrase.BUILT_IN), carried)
        for name in carried:
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, f"its own phrase named '{name}'"):
                phrase.name_in(pathlib.Path("folder", name + ".phrase.json"))


class LawsAtPoints(unittest.TestCase):
    """The low-pass and mixer laws at a few points, on and off the keys and the range measured. The
    phrase writer hands their tables to the app, so a table that moves shows here."""

    def test_the_low_pass_is_as_pinned(self):
        for (panel, knob, key), hz in {(LEFT, 0.3, 48): 554.6917, (LEFT, 0.52, 55): 3880.9831,
                                       (LEFT, 0.3, 84): 4699.0917, (CENTER, 0.52, 60): 4460.0676,
                                       (CENTER, 0.05, 48): 31.261721, (CENTER, 0.75, 96): 46104.7466}.items():
            self.assertAlmostEqual(laws.cutoff_f6(panel, knob, key) / hz, 1.0, 6, (panel, knob, key))
        # The knob stops at both ends of its range: at 0.05 on a high key, at 0.75 for a high corner.
        for (panel, hz, key), knob in {(LEFT, 1500.0, 48): 0.424291, (LEFT, 1500.0, 55): 0.373647,
                                       (LEFT, 300.0, 84): 0.05, (LEFT, 20000.0, 48): 0.75,
                                       (CENTER, 1500.0, 96): 0.058538, (CENTER, 6000.0, 66): 0.543299}.items():
            self.assertAlmostEqual(laws.cutoff_knob(panel, hz, key), knob, 5, (panel, hz, key))

    def test_the_mixer_is_as_pinned(self):
        for value, db in {0: -70.0, 10: -46.95, 63: -5.6375, 127: 0.0}.items():
            self.assertAlmostEqual(laws.vol_db(value), db, 6)
        for db, value in {-70.0: 0.0, -30.0: 23.7273, -1.0: 88.3333, 6.0: 100.0}.items():
            self.assertAlmostEqual(laws.vol_cc(db), value, 3)


class PinnedFigures(unittest.TestCase):
    """Figures of the synthetic plan, pinned so that a change in what the planner computes shows.

    Every figure was read under Python 3.12 with numpy 2.2.6 and scipy 1.15.3, and under Python
    3.14 with numpy 2.5.5 and scipy 1.17.1. The two gave the same figures and the same file for
    this clip. The fit is a search, and the tolerances leave room for a library that stops it a
    step away.

    The hiss rule changes nothing in this clip, and the two zero counts pin that: its burst was
    never classed voiced, and its voice has no hiss on top. HissClip plans a clip where both
    halves of the rule act.
    """

    # name: (pinned value, how far off it may be)
    PINNED = {
        "common gain, dB": (-13.2980, 0.01),
        "voiced fit error summed over frames, dB": (81.1643, 0.01),
        "LEFT band knobs summed over voiced frames, 7-bit steps": (7055, 3),
        "CENTER band knobs summed over voiced frames, 7-bit steps": (10094, 3),
        "LEFT corner summed over voiced frames, log10 Hz": (127.7822, 0.01),
        "CENTER corner summed over voiced frames, log10 Hz": (135.1669, 0.01),
        "LEFT mixer summed over voiced frames": (1897, 2),
        "CENTER mixer summed over voiced frames": (1730, 2),
        "noise fit error, dB": (6.1103, 0.02),
        "frames RIGHT sounds": (6, 0),
        "frames CENTER is noise": (5, 0),
        "voiced frames made noise alone": (0, 0),
        "voiced frames given noise over the voice": (0, 0),
        "low-band periodicity summed over voiced frames": (38.8140, 0.001),
        "top-band periodicity summed over voiced frames": (39.3299, 0.001),
        "RIGHT band knobs summed over its frames, 7-bit steps": (1769, 3),
        "CENTER band knobs summed over its noise frames, 7-bit steps": (1425, 3),
        "RIGHT mixer summed over its frames": (98, 2),
        "CENTER mixer summed over its noise frames": (121, 2),
        "notes": (8, 0),
        "milliseconds a note leaves ahead of its frame": (4, 0),
        "control changes": (375, 3),
        "pitch changes on LEFT": (63, 1),
        "pitch changes on CENTER": (63, 1),
        "CUTOFF changes on LEFT": (10, 1),
        "CUTOFF changes on CENTER": (9, 1),
        "band changes on LEFT": (36, 2),
        "band changes on CENTER": (38, 2),
        "band changes on RIGHT": (15, 1),
        "RESONANCE INT changes on RIGHT": (0, 0),
        "waveform, SCALE and noise depth changes on RIGHT": (3, 0),
        "volume changes on LEFT": (41, 2),
        "volume changes on CENTER": (62, 2),
        "volume changes on RIGHT": (33, 2),
        "noise switch changes on CENTER": (2, 0),
    }

    @classmethod
    def setUpClass(cls):
        cls.made = shared()
        cls.plan = cls.made["plan"]

    def figures(self):
        """The synthetic plan's figures under the names PINNED uses."""
        planned = self.plan
        fit = planned.voiced
        noise = planned.noise
        is_voiced = planned.classes == VOICED
        sent = {}
        leads = set()
        for tick, channel, kind, first, _ in messages_of(self.made["data"]):
            if kind == 0xB0:
                sent[(channel, first)] = sent.get((channel, first), 0) + 1
            else:
                leads.add(-tick % 10)

        def changes(channel, numbers):
            """How many control changes the file holds for these controls on one channel."""
            return sum(sent.get((channel, number), 0) for number in numbers)

        left_steps = float(np.sum(fit.left_knobs[is_voiced]) * 127)
        center_steps = float(np.sum(fit.center_knobs[is_voiced]) * 127)
        left_corners = float(np.sum(np.log10(fit.left_corner_hz[is_voiced])))
        center_corners = float(np.sum(np.log10(fit.center_corner_hz[is_voiced])))
        right_noise_steps = float(np.nansum(noise.right_knobs[noise.right_on]) * 127)
        center_noise_steps = float(np.nansum(noise.center_knobs[noise.center_on]) * 127)
        # Every note leaves the same time ahead of its 10 ms frame, or this figure is -1.
        lead_ms = leads.pop() if len(leads) == 1 else -1
        return {
            "common gain, dB": planned.gain_db,
            "voiced fit error summed over frames, dB": float(np.sum(fit.error_db[is_voiced])),
            "LEFT band knobs summed over voiced frames, 7-bit steps": left_steps,
            "CENTER band knobs summed over voiced frames, 7-bit steps": center_steps,
            "LEFT corner summed over voiced frames, log10 Hz": left_corners,
            "CENTER corner summed over voiced frames, log10 Hz": center_corners,
            "LEFT mixer summed over voiced frames": float(np.sum(planned.mixer[LEFT][is_voiced])),
            "CENTER mixer summed over voiced frames": float(np.sum(planned.mixer[CENTER][is_voiced])),
            "noise fit error, dB": float(np.nanmax(noise.error_db)),
            "frames RIGHT sounds": int(noise.right_on.sum()),
            "frames CENTER is noise": int(noise.center_on.sum()),
            "voiced frames made noise alone": int(planned.noise_alone.sum()),
            "voiced frames given noise over the voice": int(planned.noise_over.sum()),
            "low-band periodicity summed over voiced frames": float(np.sum(planned.periodic_low[is_voiced])),
            "top-band periodicity summed over voiced frames": float(np.sum(planned.periodic_top[is_voiced])),
            "RIGHT band knobs summed over its frames, 7-bit steps": right_noise_steps,
            "CENTER band knobs summed over its noise frames, 7-bit steps": center_noise_steps,
            "RIGHT mixer summed over its frames": float(np.nansum(planned.mixer[RIGHT])),
            "CENTER mixer summed over its noise frames": float(np.nansum(planned.mixer[CENTER][~is_voiced])),
            "notes": self.made["manifest"]["counts"]["notes"],
            "milliseconds a note leaves ahead of its frame": lead_ms,
            "control changes": self.made["manifest"]["counts"]["ccs"],
            "pitch changes on LEFT": changes(LEFT, (34, 35)),
            "pitch changes on CENTER": changes(CENTER, (34, 35)),
            "CUTOFF changes on LEFT": changes(LEFT, (39,)),
            "CUTOFF changes on CENTER": changes(CENTER, (39,)),
            "band changes on LEFT": changes(LEFT, (51, 52, 53)),
            "band changes on CENTER": changes(CENTER, (51, 52, 53)),
            "band changes on RIGHT": changes(RIGHT, (51, 52, 53)),
            "RESONANCE INT changes on RIGHT": changes(RIGHT, (50,)),
            "waveform, SCALE and noise depth changes on RIGHT": changes(RIGHT, (36, 88, 90)),
            "volume changes on LEFT": changes(1, (22,)),
            "volume changes on CENTER": changes(1, (23,)),
            "volume changes on RIGHT": changes(1, (24,)),
            "noise switch changes on CENTER": changes(CENTER, (92,)),
        }

    def test_every_setting_is_as_pinned(self):
        # Some settings do nothing to this clip (a gap to bridge, a key with no vowel next to it),
        # so the figures cannot see them change. Their values are pinned here.
        self.assertEqual(VOICED_SETTINGS, dict(
            floor_db=50.0, mu_band=10.0, mu_corner=5.0, periods=4.0, starts=4, left_lo=150.0, left_hi=9000.0,
            center_lo=250.0, center_hi=4800.0))
        self.assertEqual(HISS_SETTINGS, dict(
            hiss_lo_hz=1500.0, hiss_within_db=30.0, alone_low_per=0.5, alone_dom_db=6.0, alone_top_per=0.7,
            overlay_lo_hz=3000.0, overlay_trig_hz=5000.0, overlay_db=8.0, overlay_min_run=2))
        self.assertEqual(plan.DEFAULT, dict(
            VOICED_SETTINGS, **HISS_SETTINGS, bridge=3, tail=1, lead_ms=4.0, c_trim_db=2.5))
        self.assertEqual(NOISE_SETTINGS, dict(
            mu=2.0, mu_anchor=2.0, over_w=2.5, r_lo=420.0, r_hi=9000.0, c_lo=300.0, c_hi=6000.0, layer_cost=0.25,
            top=2, key_default=55, split=3, split_gain=0.15))
        self.assertEqual((noise.FLOOR_DB, noise.TOP_BANDS_HZ, noise.TOP_BANDS_WEIGHT), (30.0, 9000.0, 0.7))
        self.assertEqual((plan.TARGET_RMS, plan.TARGET_TOP), (-34.0, -27.0))
        self.assertEqual((HARMONICS, FIT_TOP_HZ), (60, 5500.0))
        self.assertEqual((laws.REF_CC, laws.LEFT_DRY_DB), (40, -8.9))
        self.assertEqual(self.plan.settings, plan.DEFAULT)
        self.assertEqual(self.plan.noise.settings, NOISE_SETTINGS)

    def test_the_frames_are_classed_as_pinned(self):
        classes = [int(kind) for kind in self.plan.classes]
        stretches = []
        for kind in classes:
            if stretches and stretches[-1][0] == kind:
                stretches[-1][1] += 1
            else:
                stretches.append([kind, 1])
        self.assertEqual(stretches, [[SILENT, 5], [UNVOICED, 5], [VOICED, 41], [SILENT, 11]])

    def test_the_keys_are_as_pinned(self):
        notes = notes_of(self.made["data"])
        # RIGHT plays a high cluster through the burst's first frame and a low one through the
        # rest, and one frame on into the voice.
        self.assertEqual({channel: [key for key, _, _ in found] for channel, found in notes.items()},
                         {LEFT: [58], CENTER: [58], RIGHT: [61, 65, 69, 85, 89, 93]})
        self.assertEqual(self.plan.key, 58)
        noise = self.plan.noise
        sounding = np.where(noise.right_on)[0]
        self.assertEqual(list(sounding), [5, 6, 7, 8, 9, 10])
        self.assertEqual([noise.kind[i] for i in sounding], ["hi3_pulse4"] + ["lo3_saw4"] * 5)
        self.assertEqual([noise.shape[i] for i in sounding], ["bank"] * 6)
        self.assertEqual(noise.splits, [(5, 10, [1])])
        self.assertEqual((laws.NOISE_KINDS["hi3_pulse4"]["keys"], laws.NOISE_KINDS["lo3_saw4"]["keys"]),
                         ([85, 89, 93], [61, 65, 69]))

    def test_the_figures_are_as_pinned(self):
        figures = self.figures()
        self.assertEqual(sorted(figures), sorted(self.PINNED))
        off = [f"{name}: {figures[name]:.6g}, pinned {pinned:.6g} within {slack:g}"
               for name, (pinned, slack) in self.PINNED.items() if abs(figures[name] - pinned) > slack]
        self.assertEqual(off, [])


if __name__ == "__main__":
    unittest.main()
