"""A voice sings three notes and the synth answers each with a tuned chord that follows its slides.

    python3 -I scripts/showcase/voice_chords.py --dry-run
    python3 -I scripts/showcase/voice_chords.py [--name SESSION]

The voice is corpus/voice/sing1b.wav, a generated take that ships with the app, so no microphone is
opened. The run is Sing mode through replay_voice, at the levels Stage starts with, written out below as a
policy of this clip: so it is the same whatever sound and settings the player has, and a chord is gone
before the next one.

It needs the app running with the synth connected in multi-channel mode. The take is silent for its first
14 s, so the clip is the 10 s from there. Open Stage in the window first.

The run is a job that puts back what it moved when it ends, so there is nothing to undo, and this
script has its own play() where the other clips use clip_player's. Each way it can end:

- Not started. Something else plays, a Stage mode included, or the app refuses the run. What plays goes on
  and no PANIC is sent.
- Done. The run is cancelled, and the app puts back what it moved.
- The run ended by itself before the clip did: the window took control, PANIC was pressed or the level guard
  stopped it. It is over, so no PANIC is sent, since a person may be playing. This is seen only at the clip's
  end.
- Ctrl-C or any other error: PANIC on a session of its own, unless the window or another session has control
  by then. A start whose answer got lost counts here, since the run may be on.

In each of them a recording that was started is stopped. All but Done end in an error that says what happened.
"""
import argparse
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run_player as rp  # noqa: E402

cp, base = rp.cp, rp.base
TAKE = "sing1b"
# When the take's three notes begin, in seconds, read from the file's level (test_voice_chords.py).
NOTES_S = (14.3, 17.35, 21.0)
CLIP_S = (14.0, 24.5)

# The release that Sing's design gives a chord. Sing lengthens it to 0.7 after a held note. On the synth the
# chord before then rang on for a second under the new one, a semitone off.
RELEASE = 0.55
# How deep each panel's own vibrato goes, in steps of the knob of 127. A step deeper CENTER swings a third
# of a semitone either way.
VIBRATO_STEPS = (1, 2)
CHORUS_CENTS = (0.0, 3.0, -3.0)
# Sing's levels at the sensitivity Stage starts with, dBFS.
GATE, SUNG, HISS_ON, HISS_OFF = -54.0, -48.0, -62.0, -66.0
HISS, TONE = {"switch": "hiss", "on": True}, {"switch": "hiss", "on": False}


def setup():
    """Sing's sound, with every other control at rest and the three volumes down."""
    common = {"cutoff": 0.38, "peak": 0.1, "reso_1": 0.5, "reso_2": 0.59, "reso_3": 0.74, "reso_intensity": 0.85, "em_sustain": 1.0}
    left = dict(common, sg_mod_on=True, mg1_freq=0.3922, em_attack=0.25, em_release=RELEASE, amp_mod=0.5)
    center = dict(common, fine_cents=CHORUS_CENTS[1], sg_mod_on=True, mg1_freq=0.4106, em_attack=0.5, em_release=RELEASE)
    right = dict(common, fine_cents=CHORUS_CENTS[2], sg_waveform="pwm", sg_pwm_intensity=0.6, mg2_freq=0.03, sg_mod_mg1=0.25,
                 mg1_waveform="pink_noise", mg1_freq=1.0, em_attack=0.55, em_release=0.2)
    return cp.whole_sound([left, center, right], (0.0, 0.0, 0.0), tuning=False)


def rule(name, reads, heard, knob, field, panels, smoothing_ms=0.0, rate_hz=100.0, **more):
    """`field` goes along `knob`, two ends, as what is read goes along `heard`."""
    return dict({"id": name, "input": reads, "smoothing_ms": smoothing_ms, "map": {"kind": "linear", "from": list(heard), "to": list(knob)},
                 "target": {"field": field, "panels": list(panels)}, "hysteresis_steps": 1.0, "max_rate_hz": rate_hz}, **more)


def rules():
    """Sing's rules. A panel follows the voice's vowel a little apart from the others, and LEFT alone bends with
    all that the voice does."""
    duck = {"input": "voice_consonant_dbfs", "from": [-62.0, -58.0], "attack_ms": 5.0, "release_ms": 25.0}
    shape = "voice_level_line_own_db", (-18.0, 0.0), (0.0, 0.68), "ch_volume"
    bright = "voice_bright_db", (-8.0, 8.0), (0.36, 0.72), "cutoff"
    out = [rule("lead", "voice_level_held_own_db", (-24.0, 0.0), (0.0, 100 / 127), "ch_volume", [1], 5.0, hysteresis_steps=2.0, duck=duck),
           rule("bloom_2", *shape, [2], 60.0, 50.0, hysteresis_steps=2.0, duck=duck),
           rule("bloom_3", *shape, [3], 60.0, 50.0, hysteresis_steps=2.0, when=TONE),
           rule("bright", *bright, [1, 2], 40.0, 50.0), rule("bright_3", *bright, [3], 40.0, 50.0, when=TONE),
           rule("edge", "voice_band_dbfs", (-70.0, -46.0), (0.05, 0.4), "peak", [1], 60.0, 50.0, band_hz=[2000.0, 5000.0])]
    for panel, c in enumerate(CHORUS_CENTS, 1):
        span = 100.0 - abs(c)    # FINE ends at 100 cents
        reads = "voice_pitch_off_cents" if panel == 1 else "voice_chord_off_cents"
        out.append(rule(f"bend_{panel}", reads, (-span, span), (c - span, c + span), "fine_cents", [panel], 10.0))
    for panel, scale, smoothing_ms in ((1, 1.0, 15.0), (2, 0.94, 45.0), (3, 1.06, 45.0)):
        for k in (1, 2, 3):
            out.append({"id": f"p{panel}_f{k}", "input": f"voice_f{k}_hz", "smoothing_ms": smoothing_ms, "map": {"kind": "follow", "scale": scale},
                        "target": {"field": f"reso_{k}", "panels": [panel]}, "hysteresis_steps": 1.0, "max_rate_hz": 50.0,
                        **({"when": TONE} if panel == 3 else {})})
    out += [rule("attack_1", "voice_attack_ms", (250.0, 600.0), (0.0, 0.25), "em_attack", [1]),
            rule("attack_2", "voice_attack_ms", (250.0, 600.0), (0.0, 0.5), "em_attack", [2]),
            rule("release", "voice_ring_ms", (250.0, 1200.0), (0.2, RELEASE), "em_release", [1, 2])]
    # The map ends 0.4 of a step past the step, which still rounds to it.
    out += [rule(f"vibrato_{panel}", "voice_straight_ms", (500.0, 700.0), (0.0, (step + 0.4) / 127), "sg_mod_mg1", [panel])
            for panel, step in enumerate(VIBRATO_STEPS, 1)]
    hiss = "voice_consonant_dbfs", (-62.0, -44.0)
    out += [rule("register", "voice_sung_register", (0.0, 1.0), (0.7, 0.95), "reso_intensity", [1, 2], 120.0, 50.0),
            rule("breath", "voice_breathiness", (0.5, 2.0), (0.85, 0.5), "reso_intensity", [3], 150.0, 50.0, when=TONE),
            rule("hiss_level", *hiss, (0.0, 0.3), "ch_volume", [3], 5.0, hysteresis_steps=2.0, when=HISS),
            rule("hiss_open", *hiss, (1.0, 1.0), "cutoff", [3], 5.0, 50.0, when=HISS)]
    return out + [rule(f"hiss_{k}", "voice_hf_centroid_hz", (3500.0, 6500.0), (0.72 + off, 0.92 + off), f"reso_{k}", [3], 5.0, 50.0, when=HISS)
                  for k, off in ((1, 0.02), (2, 0.0), (3, -0.02))]


def switches():
    """A consonant turns RIGHT into noise, a head voice takes the edge off LEFT and CENTER, a fry voice beats LEFT."""
    soft = {"sg_waveform": "triangle"}
    return [{"id": "hiss", "input": "voice_consonant_dbfs", "smoothing_ms": 5.0, "on_at": HISS_ON, "off_at": HISS_OFF, "release_ms": 40.0,
             "patch": {"panel_3": {"sg_mod_on": True, "em_attack": 0.0, "em_release": 0.1}}, "notes": {"panel": 3, "keys": list(range(85, 97))}},
            {"id": "head", "input": "voice_head", "smoothing_ms": 500.0, "on_at": 1.15, "off_at": 0.25, "hold_ms": 100.0,
             "patch": {"panel_1": soft, "panel_2": soft}},
            {"id": "fry", "input": "voice_fry", "smoothing_ms": 400.0, "on_at": 5.0, "off_at": 0.5, "hold_ms": 100.0,
             "patch": {"panel_1": {"amp_mod_on": True, "mg1_freq": 0.6185}}}]


def policy():
    """Sing mode written out. Asked for by its name, Sing takes the player's sound and settings in as well: the
    controls it does not name, SLOPPY and how quick the chords follow. All of that is fixed here."""
    return {"name": "sing", "description": "Sing's chords on a sound and on settings of their own", "voice_gate_dbfs": GATE,
            "setup": setup(), "rules": rules(), "switches": switches(), "panel_detune_cents": [0.0, 1.955, -13.686],
            "sung_notes": {"voices": [{"panel": 1, "semitones": 0}, {"panel": 2, "semitones": 7}, {"panel": 3, "semitones": 16}],
                           "transpose_semitones": 12, "on_level_dbfs": SUNG, "change_cents": 70.0, "change_ms": 80.0, "onset_ms": 20.0,
                           "release_ms": 150.0, "ornament_ms": 200.0, "centre_ms": 200.0}}


CALL = ("replay_voice", {"file": TAKE, "policy": policy()})


def clip():
    return cp.Clip("voice_chords", "One sung note becomes one tuned chord", "Stage", [cp.Call(0.0, *CALL, "the take, sung to the synth")], CLIP_S[1])


def play(client, record=None, clock=time.monotonic, sleep=time.sleep, out=sys.stdout):
    """Play the take once, recorded as session `record` when one is named. The module's text has each way
    it ends."""
    base.preflight(client)
    cp.nothing_else_plays(client)
    begun, job = set(), None
    try:
        if record:
            cp.begin(client, "record_session", {"action": "start", "name": record, "include_mic": False}, begun)
        t0 = clock()
        job = cp.begin(client, *CALL, begun)["job_id"]
        out.write(f"the voice begins to sing in {NOTES_S[0]:.0f} s\n")
        out.flush()
        base.wait_until(client, t0 + CLIP_S[1], clock, sleep)
        ended = client.call("get_job", {"job_id": job})
        if ended.get("state") != "running":
            raise base.ToolError(f"the run ended early: {ended.get('reason') or ended.get('state')}")
        client.call("cancel_job", {"job_id": job})
        job = None
        begun.discard(CALL[0])
        if record:
            client.call("record_session", {"action": "stop"})
    except (Exception, KeyboardInterrupt) as e:
        # The job says whether the run is over. What sounds then is not the clip's, so it gets no PANIC.
        over = rp.ended_early(client, job) if job and isinstance(e, base.ToolError) else None
        out.write(f"stopped: {cp.why(over or e)}\n")
        if over:
            begun.discard(CALL[0])
        cp.let_go(client, begun, out)
        if over:
            raise over from e
        raise


def main(argv=None):
    ap = argparse.ArgumentParser(description="One sung note becomes one tuned chord")
    ap.add_argument("--dry-run", action="store_true", help="check the mode with the app and play nothing")
    ap.add_argument("--name", default=None, help="also record it with record_session, under this new name")
    ap.add_argument("--print", action="store_true", dest="show", help="print the call as JSON and connect to nothing")
    a = ap.parse_args(argv)
    if a.show:
        json.dump([{"at": 0.0, "tool": CALL[0], "args": CALL[1]}], sys.stdout, indent=1)
        sys.stdout.write("\n")
        return
    client = base.HttpClient()
    try:
        if a.dry_run:
            client.call("run_policy", {"policy": CALL[1]["policy"], "dry_run": True})
            sys.stdout.write("the policy: accepted. replay_voice has no dry run, so the take itself was not checked\n")
        else:
            play(client, a.name)
    finally:
        client.close()


if __name__ == "__main__":
    main()
