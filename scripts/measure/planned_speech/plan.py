"""A speech clip planned for three PS-3300 panels, and several planned clips as one control file.

LEFT    the voice source and the first formant: one sawtooth key held through each voiced
        stretch, its pitch by COARSE and FINE, its bands, corner and mixer level every 10 ms.
CENTER  the upper formants on the same key and pitch. Ahead of the voice it holds the coming
        vowel's key under noise, and turns the noise switch off when the voice starts.
RIGHT   consonant noise: a key cluster under noise through its resonators or past them, alone or
        on top of the voice (hiss.py).

A plan reads its whole clip before it decides anything. So it serves a replay of a finished clip
and cannot follow a live voice.

The file expects the synth to hold SETUP when it starts: a control change that would only repeat
what SETUP set is left out of the file.
"""
from dataclasses import dataclass

import numpy as np

from . import hiss, laws, midi
from .analysis import HOP_S, SILENT, UNVOICED, VOICED, Tracks, classify, front_end, periodicity, runs
from .laws import CENTER, LEFT, PANELS, RIGHT
from .noise import NoiseFit
from .noise import fit as fit_noise
from .noise import targets as noise_targets
from .voiced import DEFAULT as VOICED_DEFAULT
from .voiced import VoicedFit, center_hz, fit_voiced, left_hz

# What the plan aims a clip's predicted level at, dBFS at the synth's return.
TARGET_RMS = -34.0       # over its active frames
TARGET_TOP = -27.0       # its loudest frame
# The settings of the voiced fit and of the hiss rule, and four of the plan's own. A setting whose
# name starts with "n_" goes to the noise fit under the rest of its name.
DEFAULT = dict(
    VOICED_DEFAULT,
    **hiss.DEFAULT,
    bridge=3,           # a voicing dropout of up to this many frames inside a loud voiced stretch is bridged
    tail=1,             # how many frames RIGHT's noise may run on into the voiced stretch after it
    lead_ms=4.0,        # how early every event leaves
    # While CENTER's bands move, its voiced sound was measured 2 to 3 dB under the static law from
    # 1.2 to 4 kHz (the static law itself held within 1.5 dB on every key), so CENTER's mixer asks
    # this much more. The prediction in VoicedFit.center_partials_db stays what the static law gives.
    c_trim_db=2.5,
)

_KEY_GAIN = laws.key_gain_table()


@dataclass(eq=False)
class Plan:
    """What one clip asks of the synth, one row a frame."""

    name: str
    frames: int
    classes: np.ndarray         # SILENT, VOICED or UNVOICED, after the hiss rule
    tracks: Tracks
    voiced: VoicedFit           # None when the plan leaves the voice out
    noise: NoiseFit             # None when the plan leaves the noise out
    gain_db: float              # the common gain on every level
    mixer: dict                 # {panel: mixer control value per frame, nan where the panel is silent}
    key: int                    # the median key of the voiced frames, 60 when there are none
    f0: np.ndarray              # Hz, nan where the tracker found no voice
    power: np.ndarray           # predicted power of each frame before the common gain
    settings: dict
    noise_alone: np.ndarray     # bool: the tracker called the frame voiced, the plan makes it noise alone
    noise_over: np.ndarray      # bool: a voiced frame with RIGHT's noise on top of the voice
    periodic_low: np.ndarray    # how periodic the low band is at the pitch, up to 1; 1 where not read
    periodic_top: np.ndarray    # the same for the top band's envelope


def key_gain(panel, key):
    """dB this key on this panel reads over what the laws say: 0 where it was not measured."""
    return float(_KEY_GAIN.get(str(panel), {}).get(str(int(key)), 0.0))


def plan_clip(samples, sr, name="clip", target_rms=TARGET_RMS, target_top=TARGET_TOP, voice=True, noise=True,
              **over):
    """Plan one clip.

    samples: one channel, full scale at 1. voice, noise: False leaves that part out. over:
    settings that replace those of DEFAULT.
    """
    cfg = dict(DEFAULT)
    cfg.update(over)
    tracks = front_end(samples, sr, cfg["bridge"])
    classes = classify(tracks)
    if not noise:
        classes[classes == UNVOICED] = SILENT
    if not voice:
        classes[classes == VOICED] = SILENT
    frames = tracks.frames
    target = noise_targets(samples, sr, frames)
    has_pitch = ~np.isnan(tracks.f0)
    # The hiss rule needs a voice and noise to plan, and a pitch to read periodicity at.
    hiss_rule = voice and noise and bool(has_pitch.any())
    periodic_low = np.ones(frames)
    periodic_top = np.ones(frames)
    noise_alone = np.zeros(frames, bool)
    if hiss_rule:
        pitch_everywhere = np.interp(np.arange(frames), np.where(has_pitch)[0], tracks.f0[has_pitch])
        periodic_low, periodic_top = periodicity(samples, sr, pitch_everywhere)
        noise_alone = hiss.noise_alone(classes, tracks.low, target, periodic_low, periodic_top, cfg)
        classes[noise_alone] = UNVOICED
    is_voiced = classes == VOICED
    is_unvoiced = classes == UNVOICED
    voiced = fit_voiced(samples, sr, tracks, classes, cfg) if voice else None
    power = np.zeros(frames)
    if voice:
        center_power = np.sum(10 ** (voiced.center_partials_db[is_voiced] / 10), axis=1)
        left_power = np.sum(10 ** (voiced.left_partials_db[is_voiced] / 10), axis=1)
        power[is_voiced] = (center_power + left_power) / 2
    power[is_unvoiced] += np.sum(10 ** (target[is_unvoiced] / 10), axis=1)
    # One gain for the whole clip puts its predicted level at the targets.
    active = power > power.max() / 1000.0
    gain_db = float(min(target_rms - 10 * np.log10(np.mean(power[active])), target_top - 10 * np.log10(power.max())))
    reference_db = laws.vol_db(laws.REF_CC)
    if voice:
        center_key_gain = np.array([key_gain(CENTER, key) for key in voiced.keys])
        left_key_gain = np.array([key_gain(LEFT, key) for key in voiced.keys])
    else:
        center_key_gain = np.zeros(frames)
        left_key_gain = np.zeros(frames)
    if voice and np.any(is_voiced):
        # The gain comes down until the loudest voiced frame fits under mixer value 90.
        center_top = float(np.nanmax((voiced.center_level_db - center_key_gain)[is_voiced]))
        left_top = float(np.nanmax((voiced.left_level_db - left_key_gain)[is_voiced]))
        need = max(reference_db + center_top + cfg["c_trim_db"] + gain_db, reference_db + left_top + gain_db)
        if need > laws.vol_db(90):
            gain_db -= need - laws.vol_db(90)
    fitted_noise = None
    noise_over = np.zeros(frames, bool)
    if noise:
        noise_settings = {option[2:]: value for option, value in cfg.items() if option.startswith("n_")}
        sources = laws.noise_sources()
        fitted_noise = fit_noise(target, classes, voiced, gain_db, sources, tail=cfg["tail"], **noise_settings)
        if hiss_rule:
            fit_power = hiss.voiced_power(voiced, np.where(is_voiced, tracks.f0, np.nan), sr)
            noise_over = hiss.overlay_frames(classes, has_pitch, target, fit_power, fitted_noise.right_on, cfg)
            hiss.lay_over(fitted_noise, noise_over, target, fit_power, classes, gain_db, sources, cfg)
    mixer = {panel: np.full(frames, np.nan) for panel in PANELS}
    if voice:
        for i in np.where(is_voiced)[0]:
            center_db = reference_db + voiced.center_level_db[i] - center_key_gain[i] + cfg["c_trim_db"] + gain_db
            left_db = reference_db + voiced.left_level_db[i] - left_key_gain[i] + gain_db
            mixer[CENTER][i] = round(laws.vol_cc(center_db))
            mixer[LEFT][i] = round(laws.vol_cc(left_db))
    if noise:
        # Under 4 the mixer is shut, so a panel that makes noise never goes lower.
        for i in np.where(fitted_noise.right_on)[0]:
            right_db = reference_db + fitted_noise.right_level_db[i] + gain_db
            mixer[RIGHT][i] = max(4, round(laws.vol_cc(right_db)))
        for i in np.where(fitted_noise.center_on & (classes != VOICED))[0]:
            held_key_gain = key_gain(CENTER, fitted_noise.center_key[i])
            center_db = reference_db + fitted_noise.center_level_db[i] - held_key_gain + gain_db
            mixer[CENTER][i] = max(4, round(laws.vol_cc(center_db)))
    key = int(np.median(voiced.keys[is_voiced])) if voice and np.any(is_voiced) else 60
    return Plan(name=name, frames=frames, classes=classes, tracks=tracks, voiced=voiced, noise=fitted_noise,
                gain_db=gain_db, mixer=mixer, key=key, f0=tracks.f0, power=power, settings=cfg,
                noise_alone=noise_alone, noise_over=noise_over, periodic_low=periodic_low,
                periodic_top=periodic_top)


def join(plans, lead_s=0.6, gap_s=0.9, tail_s=0.4):
    """Several clips on one frame grid: the frame each starts at, and the length of it all in frames."""
    gap = int(round(gap_s / HOP_S))
    starts = []
    frame = int(round(lead_s / HOP_S))
    for plan in plans:
        starts.append(frame)
        frame += plan.frames + gap
    return starts, frame - gap + int(round(tail_s / HOP_S))


def _time(frame):
    """When a frame starts on the file's clock, seconds."""
    return round(frame * HOP_S, 3)


def _voiced_frames(plan):
    """The frames a panel plays the voice in."""
    if plan.voiced is None:
        return np.zeros(plan.frames, bool)
    return (plan.classes == VOICED) & ~np.isnan(plan.f0)


def _pitch_controls(t, hz, key, panel):
    """COARSE and FINE that make the held `key` sound `hz`, within 7.9 semitones of the key."""
    key_hz = 440.0 * 2 ** ((key - 81) / 12.0)
    semitones = float(np.clip(12 * np.log2(hz / key_hz), -7.9, 7.9))
    coarse = midi.from_cc("coarse_semitones", midi.to_cc("coarse_semitones", float(np.clip(semitones, -7.0, 7.0))))
    fine = float(np.clip((semitones - coarse) * 100.0, -99, 99))
    return [midi.control(t, panel, "coarse_semitones", coarse), midi.control(t, panel, "fine_cents", fine)]


def _left_events(plan, start):
    """LEFT: one key through each voiced stretch. The first frame's controls leave a frame early,
    so the key starts with them in place."""
    out = []
    fit = plan.voiced

    def frame_controls(t, i, key):
        """Frame i's bands, corner and pitch, sent at time t."""
        for band in range(3):
            out.append(midi.control(t, LEFT, f"reso_{band + 1}", float(fit.left_knobs[i][band])))
        out.append(midi.control(t, LEFT, "cutoff", laws.cutoff_knob(LEFT, float(fit.left_corner_hz[i]), key)))
        out.extend(_pitch_controls(t, plan.f0[i], key, LEFT))

    for a, b in runs(_voiced_frames(plan)):
        key = int(fit.keys[a])
        frame_controls(_time(start + a - 1), a, key)
        out.append(midi.note_on(_time(start + a), LEFT, key))
        for i in range(a + 1, b):
            frame_controls(_time(start + i), i, key)
        out.append(midi.note_off(_time(start + b), LEFT, key))
    return out


# What CENTER plays in a frame.
_REST, _VOICE, _NOISE = 0, 1, 2


def _center_events(plan, start, noise_on):
    """CENTER: the voice, or noise on the same key ahead of or after the voice.

    noise_on: how the last clip left CENTER's noise switch. Returns the events and how this clip
    leaves the switch.
    """
    out = []
    frames = plan.frames
    voiced = plan.voiced
    noise = plan.noise
    mode = np.full(frames, _REST)
    held = np.zeros(frames, int)      # the key CENTER holds, 0 for none
    if voiced is not None:
        is_voiced = _voiced_frames(plan)
        mode[is_voiced] = _VOICE
        held[is_voiced] = voiced.keys[is_voiced]
    if noise is not None:
        is_noise = noise.center_on & (mode == _REST)
        mode[is_noise] = _NOISE
        held[is_noise] = noise.center_key[is_noise]

    def frame_controls(t, i, key, a, b):
        """Frame i's bands, corner and pitch, sent at time t. a to b is the stretch its key holds."""
        if mode[i] == _VOICE:
            for band in range(3):
                out.append(midi.control(t, CENTER, f"reso_{band + 1}", float(voiced.center_knobs[i][band])))
            corner_hz = float(voiced.center_corner_hz[i])
            out.append(midi.control(t, CENTER, "cutoff", laws.cutoff_knob(CENTER, corner_hz, key)))
            out.extend(_pitch_controls(t, plan.f0[i], key, CENTER))
        else:
            for band in range(3):
                out.append(midi.control(t, CENTER, f"reso_{band + 1}", float(noise.center_knobs[i][band])))
            out.append(midi.control(t, CENTER, "cutoff", 0.75))
            # Noise sits at the pitch of the next voiced frame on this key, or else of the last one.
            later = [j for j in range(i, b) if mode[j] == _VOICE]
            earlier = [j for j in range(a, i) if mode[j] == _VOICE]
            j = later[0] if later else earlier[-1] if earlier else None
            if j is not None:
                out.extend(_pitch_controls(t, plan.f0[j], key, CENTER))

    i = 0
    while i < frames:
        if held[i] == 0:
            i += 1
            continue
        a = i
        while i < frames and held[i] == held[a]:
            i += 1
        b = i
        key = int(held[a])
        # After silence the first frame's controls leave a frame early, as on LEFT.
        quiet_before = a == 0 or held[a - 1] == 0
        t = _time(start + a - 1) if quiet_before else _time(start + a)
        want_noise = mode[a] == _NOISE
        if want_noise != noise_on:
            out.append(midi.control(t, CENTER, "sg_mod_on", bool(want_noise)))
            noise_on = want_noise
        frame_controls(t, a, key, a, b)
        out.append(midi.note_on(_time(start + a), CENTER, key))
        for j in range(a + 1, b):
            want_noise = mode[j] == _NOISE
            if want_noise != noise_on:
                out.append(midi.control(_time(start + j), CENTER, "sg_mod_on", bool(want_noise)))
                noise_on = want_noise
            frame_controls(_time(start + j), j, key, a, b)
        out.append(midi.note_off(_time(start + b), CENTER, key))
    return out, noise_on


def _right_events(plan, start, sent):
    """RIGHT: one key cluster for each stretch of one noise kind.

    sent: RIGHT's waveform, footage, noise depth and RESONANCE INT as last sent. It is brought up
    to date here and carries over to the next clip.
    """
    out = []
    noise = plan.noise
    if noise is None:
        return out
    frames = plan.frames
    last_end = -10
    j = 0
    while j < frames:
        if not noise.right_on[j]:
            j += 1
            continue
        a = j
        while j < frames and noise.right_on[j] and noise.kind[j] == noise.kind[a]:
            j += 1
        b = j
        kind = laws.NOISE_KINDS[noise.kind[a]]
        for field in ("sg_waveform", "scale", "sg_mod_mg1"):
            if sent.get(field) != kind[field]:
                # Two frames ahead, but never while the last noise still sounds.
                out.append(midi.control(_time(start + max(a - 2, last_end)), RIGHT, field, kind[field]))
                sent[field] = kind[field]

        def knobs_for(frame):
            """A bypassed frame carries the next banked frame's bands, ready for it."""
            for other in list(range(frame, b)) + list(range(frame - 1, a - 1, -1)):
                if noise.shape[other] == "bank" and np.all(np.isfinite(noise.right_knobs[other])):
                    return noise.right_knobs[other]
            return None

        for i in range(a, b):
            t = _time(start + i - 1) if i == a else _time(start + i)
            if i == a:
                t = max(t, _time(start + last_end)) if last_end > 0 else t
            intensity = 1.0 if noise.shape[i] == "bank" else 0.0
            if sent.get("reso_intensity") != intensity:
                out.append(midi.control(t, RIGHT, "reso_intensity", intensity))
                sent["reso_intensity"] = intensity
            knobs = knobs_for(i)
            if knobs is not None:
                for band in range(3):
                    out.append(midi.control(t, RIGHT, f"reso_{band + 1}", float(knobs[band])))
        last_end = b
        for key in kind["keys"]:
            out.append(midi.note_on(_time(start + a), RIGHT, key))
            out.append(midi.note_off(_time(start + b), RIGHT, key))
    return out


def _mixer_events(mixer, frames):
    """Each panel's mixer volume at every frame of the file.

    Between two sounds a volume moves in a straight line, and arrives one frame before the
    second sound starts. After the last sound it stays where that sound left it.
    """
    out = []
    for panel in PANELS:
        volume = mixer[panel]
        if not np.any(~np.isnan(volume)):
            continue
        at = [0]
        value = [0.0]
        for a, b in runs(~np.isnan(volume)):
            if a - 1 > at[-1]:
                at.append(a - 1)
                value.append(float(volume[a]))
            for i in range(a, b):
                if i > at[-1]:
                    at.append(i)
                    value.append(float(volume[i]))
        filled = np.interp(np.arange(frames), at, value)
        for i in range(frames):
            out.append(midi.control(_time(i), 0, f"vol{panel}", float(round(filled[i]))))
    return out


def lead_s(plans):
    """How early every event of these plans leaves, seconds: the first plan's lead_ms."""
    return float(plans[0].settings.get("lead_ms", 0.0)) / 1000.0 if plans else 0.0


def events(plans, starts, frames):
    """The events of planned clips on one clock, as midi.py describes them.

    starts, frames: from join(). Every event, note or control change, leaves lead_s(plans) early,
    and one that would leave before the file starts is dropped.
    """
    out = []
    mixer = {panel: np.full(frames, np.nan) for panel in PANELS}
    right_sent = {}
    center_noise_on = False
    lead = lead_s(plans)
    for plan, start in zip(plans, starts):
        for panel in PANELS:
            mixer[panel][start:start + plan.frames] = plan.mixer[panel]
        out.extend(_left_events(plan, start))
        center, center_noise_on = _center_events(plan, start, center_noise_on)
        out.extend(center)
        out.extend(_right_events(plan, start, right_sent))
    out.extend(_mixer_events(mixer, frames))
    return [(round(event[0] - lead, 3),) + tuple(event[1:]) for event in out if event[0] - lead >= 0]


# The patch the file expects, in the app's own field names: play_midi_file takes it as `patch`.
_EVERY_PANEL = dict(sg_waveform="sawtooth", scale="ft8", coarse_semitones=0.0, fine_cents=0.0, peak=0.0,
                    kbd_filter_balance=0.0, expand=0.0, em_attack=0.0, em_decay=1.0, em_sustain=1.0, em_release=0.05,
                    sg_mod_on=False, cutoff_mod_on=False, amp_mod_on=False, reso_mg2_mod_on=False)
SETUP = dict(
    panel_1=dict(_EVERY_PANEL, cutoff=0.45, reso_1=0.45, reso_2=0.45, reso_3=0.45),
    panel_2=dict(_EVERY_PANEL, cutoff=0.45, reso_intensity=1.0, reso_1=0.5, reso_2=0.65, reso_3=0.75,
                 mg1_waveform="pink_noise", mg1_freq=1.0, sg_mod_mg1=1.0),
    panel_3=dict(_EVERY_PANEL, scale="ft4", reso_intensity=1.0, reso_1=0.7, reso_2=0.8, reso_3=0.9,
                 mg1_waveform="pink_noise", mg1_freq=1.0, sg_mod_on=True, sg_mod_mg1=1.0, sg_mod_ext=0.0),
    mixer=dict(ch1_on=True, ch2_on=True, ch3_on=True, ch1_volume=0.0, ch2_volume=0.0, ch3_volume=0.0))


def setup_start(setup):
    """The control values a setup patch leaves on the synth, as {(panel, field): value}, for
    midi.quantize() to leave out of the file.

    The three mixer volumes are taken as shut, which SETUP does. A setup that opens one would
    need its value here.
    """
    held = {}
    for panel in PANELS:
        for field, value in setup[f"panel_{panel}"].items():
            if field in midi.PANEL_CC:
                held[(panel, field)] = midi.to_cc(field, value)
    for volume in midi.MIXER_CC:
        held[(0, volume)] = 0
    return held


def _voiced_line(plan, frame, first, end):
    """One voiced frame of the stretch from `first` to `end`: both panels' bands, corner and mixer."""
    fit = plan.voiced
    center = [center_hz(band, fit.center_knobs[frame][band]) for band in range(3)]
    left = sorted(left_hz(fit.left_knobs[frame][band]) for band in range(3))
    return (f"{frame * 10:4d} ms voiced ({first * 10}-{end * 10}) key {fit.keys[frame]} f0 {plan.f0[frame]:5.1f} Hz, "
            f"LEFT bands {left[0]:5.0f} {left[1]:5.0f} {left[2]:5.0f} corner {fit.left_corner_hz[frame]:5.0f} "
            f"mixer {plan.mixer[LEFT][frame]:3.0f} | "
            f"CENTER bands {center[0]:5.0f} {center[1]:5.0f} {center[2]:5.0f} "
            f"corner {fit.center_corner_hz[frame]:5.0f} mixer {plan.mixer[CENTER][frame]:3.0f} | "
            f"fit {fit.error_db[frame]:.1f} dB")


def _noise_line(plan, frame, first, end):
    """One unvoiced frame of the stretch from `first` to `end`: what RIGHT and CENTER add to it."""
    fit = plan.noise
    line = f"{frame * 10:4d} ms noise ({first * 10}-{end * 10}) fit {fit.error_db[frame]:.1f} dB |"
    if fit.right_on[frame]:
        knobs = fit.right_knobs[frame]
        hz = [laws.RIGHT_BANK.hz(band, knobs[band]) if np.isfinite(knobs[band]) else 0 for band in range(3)]
        line += (f" RIGHT {fit.kind[frame]} {fit.shape[frame]} bands {hz[0]:5.0f} {hz[1]:5.0f} {hz[2]:5.0f} "
                 f"mixer {plan.mixer[RIGHT][frame]:3.0f} |")
    if fit.center_on[frame]:
        hz = [laws.CENTER_BANK.hz(band, fit.center_knobs[frame][band]) for band in range(3)]
        line += (f" CENTER key {fit.center_key[frame]} bands {hz[0]:5.0f} {hz[1]:5.0f} {hz[2]:5.0f} "
                 f"mixer {plan.mixer[CENTER][frame]:3.0f}")
    return line


def _hiss_line(plan, first, end, label):
    """One stretch the hiss rule changed: how periodic it read, and what RIGHT plays in it."""
    line = (f"{first * 10:4d}-{end * 10:4d} ms {label}: top periodicity {np.mean(plan.periodic_top[first:end]):+.2f}, "
            f"low {np.mean(plan.periodic_low[first:end]):+.2f}")
    fit = plan.noise
    if fit is not None and fit.right_on[first]:
        mixer = plan.mixer[RIGHT][first:end]
        line += f", RIGHT {fit.kind[first]} {fit.shape[first]} mixer {np.nanmin(mixer):.0f}-{np.nanmax(mixer):.0f}"
    return line


def describe(plan):
    """What a plan does: a line each for the first, middle and last frame of every stretch, then a
    line for every stretch the hiss rule made noise alone or laid noise over."""
    out = []
    classes = plan.classes
    for a, b in runs(classes != SILENT):
        i = a
        while i < b:
            j = i
            while j < b and classes[j] == classes[i]:
                j += 1
            line = _voiced_line if classes[i] == VOICED else _noise_line
            for frame in sorted(set([i, (i + j) // 2, j - 1])):
                out.append(line(plan, frame, i, j))
            i = j
    for label, changed in (("noise alone, was voiced", plan.noise_alone), ("noise over the voice", plan.noise_over)):
        for a, b in runs(changed):
            out.append(_hiss_line(plan, a, b, label))
    return out


def quantized(plans, starts, frames):
    """What reaches the synth of planned clips: their events through midi.quantize(), with the
    values SETUP already set left out and every control change at its planned millisecond."""
    return midi.quantize(events(plans, starts, frames), start=setup_start(SETUP), lead_s=lead_s(plans))


def control_file(plans):
    """Planned clips as the bytes of one Standard MIDI File, and the manifest that goes with it.

    The manifest says when each clip starts and holds the setup patch. Two checks stand between
    the plan and the bytes handed back. A panel control that would land just after a note of its
    panel is refused: the control was planned with the note and must leave before it. And the
    bytes are scanned, so a file that writes a protected control never leaves here.
    """
    starts, frames = join(plans)
    sent = quantized(plans, starts, frames)
    late = midi.late_controls(sent)
    if late:
        raise midi.LateControl(f"{len(late)} panel controls land 1 to 5 ms after a note-on of their panel, "
                               f"the first as (panel, note s, control s, field): {late[0]}")
    data = midi.smf_bytes(sent)
    protected = midi.scan(data)["protected"]
    if protected:
        raise midi.ProtectedControl(f"the file writes protected controls (channel, control): {protected}")
    clips = [dict(name=plan.name, at_s=round(start * HOP_S, 3), seconds=round(plan.frames * HOP_S, 3), key=plan.key,
                  gain_db=plan.gain_db)
             for plan, start in zip(plans, starts)]
    counts = dict(midi.counts(sent), controls_just_after_their_note=len(late))
    manifest = dict(clips=clips, counts=counts, setup=SETUP, lookahead="whole clip (replay only)")
    return data, manifest
