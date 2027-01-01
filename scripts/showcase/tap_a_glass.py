"""A glassy tap becomes an instrument: the tap, a tune of taps, and one that goes on as a breath.

    python3 -I scripts/showcase/tap_a_glass.py --dry-run
    python3 -I scripts/showcase/tap_a_glass.py [--as NAME] [--name SESSION]

The synth makes the tap itself, so this needs no file, no microphone and no switch of the window. The
first time, before the ten seconds, it plays the tap on a sound of its own, keeps the last second and a
half of the synth's output, puts your sound back, and has the app fit the tap to the synth. That takes a few
seconds. The fitted sounds stay in the app's list of sounds under "Synth glass" (or NAME), and the next
time the script starts from them. play_a_tap.py does the same with a recording of a real tap.

It needs the app running with the synth connected in multi-channel mode, its sound arriving at the app's
input, Call muted, and no Stage mode on. Open the front panel in the window first: Play from the keys
draws only the run that the window itself started.

run_player.py has each way the ten seconds can end. Before them, the tap can end in these:

- Done. It is fitted, and its sounds are kept under the name.
- The app refuses it. What plays goes on.
- Cut short by somebody else: the window takes control, PANIC comes from the window or another session, or
  the level guard stops it. Nothing is kept under the name, and the error says who did it. No PANIC is sent,
  since a person may be playing. The sound from before goes back, unless the window has control: then the app
  refuses that, and the script says so.
- A key pressed on the synth, Ctrl-C or any other error: PANIC, the sound from before goes back, and nothing
  is kept under the name.

The app's log of what it sent to the synth says whether the tap's keys stayed down to its end. The log is a
file beside the recording of the tap, in the app's recordings folder. The next tap under the name replaces both.
"""
import argparse
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run_player as rp  # noqa: E402

cp, base = rp.cp, rp.base
LENGTH_S = 10.0
NAME = "Synth glass"
# The tap's key on LEFT, CENTER and RIGHT.
KEYS = (79, 89, 95)
TAP_S = 1.2
KEPT_S = 1.5
# When the tap is struck, from the first call that sets its sound. What is kept begins 0.2 s before the tap. The
# volumes are up by 1.25 s, and a sound that went in at once left a low thump for up to 0.41 s on the synth.
TAP_AT_S = 2.0
# The app moves notes on a grid of 10 ms, so a key may come up this much before the tap's end.
GRID_MS = 10.0
# Semitones from the tap's own pitch, and when. The first is the tap by itself. The synth's tap rings for
# about 0.5 s, so at 0.65 s each one is over before the next.
TUNE = ((0.0, 0), (1.2, -7), (1.85, -3), (2.5, 0), (3.15, 5), (3.8, 2), (4.45, 0), (5.1, -3), (5.75, -7))
# The last one rings on: when, and where its pitch goes, a point every WOVEN_STEP_S.
WOVEN_AT_S = 6.5
WOVEN_STEP_S = 0.5
WOVEN_ST = (0, 0, 2, 2, 4, 4, 5, 5, 5)


def glass():
    """Three triangles through an open filter, each struck and dying away."""
    panel = dict(sg_waveform="triangle", scale="ft2", cutoff=0.85, peak=0.0, em_attack=0.0, em_decay=0.45,
                 em_sustain=0.0, em_release=0.45)
    return cp.whole_sound([panel] * 3, [0.6, 0.5, 0.45])


def tap():
    """One key on each panel, far enough from a chord to ring like glass."""
    notes = [(panel, 0.0, TAP_S, [key]) for panel, key in enumerate(KEYS, 1)]
    return {"name": "Glass tap", "duration_ms": int(TAP_S * 1000), "keyframes": [{"time_norm": 0.0}],
            "audition_notes": cp.note_events(notes, TAP_S)}


def tap_calls():
    """The calls that play the tap: its sound goes in with the volumes down, and it is struck at TAP_AT_S."""
    return [*cp.set_quietly(0.0, glass(), "Glass tap", "A tap for the synth to learn from", "set the sound of the tap"),
            cp.Call(TAP_AT_S, "play_trajectory", {"trajectory": tap(), "rationale": "One tap"}, "the tap")]


def policy(name, way, lane, frame_s):
    return {"name": name, "phrase": {"name": f"{name} {way}"},
            "gesture": {"expression": {"frame_s": frame_s, "lanes": {"pitch_st": lane}}}}


def clip(name=NAME):
    """The ten seconds, on the sounds kept under `name`."""
    ends = [at for at, _ in TUNE[1:]] + [WOVEN_AT_S]
    calls = []
    for (at, st), end in zip(TUNE, ends):
        # The pitch goes back once its movement is over, so the movement lasts until the next note.
        spec = policy(name, "struck", [st, st], round(end - at + 0.1, 3))
        what = "the tap" if not calls else f"the tap, {st:+d} semitones"
        if not calls:
            spec["phrase"]["set"] = {"say": True}
            calls.append(cp.Call(at, "run_policy", {"policy": spec}, what))
        else:
            calls.append(cp.Call(at, "update_policy", {"job_id": "$job", "policy": spec, "phrase": {"say": True}}, what))
    calls.append(cp.Call(WOVEN_AT_S, "update_policy", {"job_id": "$job", "phrase": {"say": True},
                         "policy": policy(name, "woven", list(WOVEN_ST), WOVEN_STEP_S)}, "the tap goes on as a breath, and rises"))
    return cp.Clip("tap_a_glass", "A tap becomes an instrument", "the front panel", calls, LENGTH_S)


def is_kept(client, name):
    """Whether the sounds the clip plays are in the app's list."""
    for way in ("struck", "woven"):
        try:
            client.call("run_policy", {"policy": {"name": name, "phrase": {"name": f"{name} {way}"}}, "duration_s": 5,
                                       "dry_run": True})
        except base.ToolError as e:
            if "no phrase named" in str(e):
                return False
            raise
    return True


def fit(client, wav, name, out):
    client.call("voice_to_gesture", {"wav": wav, "play_from_a_key": {"name": name, "texture": "breath"}})
    out.write(f"the tap is an instrument now. Its sounds stay in the app's list under {name}\n")


class TapCut(base.ToolError):
    """Somebody else ended the tap before its time."""

    def __init__(self, who):
        super().__init__(f"control lost during the tap: {who}. Nothing was kept under the name")


def check_control(client, stop_before):
    """Raise TapCut when the window or another session has control now, or the level guard made a stop since
    `stop_before`."""
    lost = cp.control_lost(client)
    if lost:
        raise TapCut(lost)
    stop = cp.last_stop(client)
    if stop is not None and stop != stop_before:
        raise TapCut(f"the level guard stopped it at {stop[1]:.1f} dBFS at the synth input. Turn the interface's input gain down")


def played_to_its_end(kept):
    """Whether each of the tap's keys came up at the tap's end and not before, by the log of sent messages
    that came with the recording `kept`."""
    log = kept.get("send_log")
    if not log:
        raise base.ToolError(f"the app does not say whether the tap played to its end: {kept.get('send_log_refused')}")
    try:
        with open(log["path"], encoding="utf-8") as f:
            sent = json.load(f)
    except (OSError, ValueError) as e:
        raise base.ToolError(f"the log of the tap cannot be read, so the tap was not used: {e}") from e
    rows = [dict(zip(sent["message_columns"], row)) for row in sent["messages"]]
    up = [r["since_start_ms"] for r in rows if r["kind"] == "note_off"]
    if sent["playback"] != tap()["name"] or len(up) != len(KEYS):
        # PANIC lets go of every key too, so keys still down mean that the app is late.
        raise base.ToolError("the tap had not ended when it was recorded, so it was not used. Start this again")
    return min(up) >= TAP_S * 1000 - GRID_MS


def make(client, name, clock=time.monotonic, sleep=time.sleep, out=sys.stdout):
    """Play the tap, keep it, put the sound back and fit the tap to the synth. The module's text has each
    way it ends."""
    base.preflight(client)
    cp.nothing_else_plays(client)
    pressed, stop_before, begun = rp.presses(client), cp.last_stop(client), set()
    try:
        t0 = clock()
        for c in tap_calls():
            base.wait_until(client, t0 + c.at, clock, sleep)
            cp.begin(client, c.tool, c.args, begun)
        base.wait_until(client, clock() + TAP_S + 0.1, clock, sleep)
        # Before the recording is written, so that what the window plays by now is not in it.
        check_control(client, stop_before)
        file = f"showcase/{'_'.join(name.lower().split())}.wav"
        kept = client.call("capture_last", {"save_wav": file, "seconds": KEPT_S, "send_log": {}})
        if rp.presses(client) != pressed:
            raise rp.KeyPressed("a key was pressed on the synth during the tap, so it was not used")
        if not played_to_its_end(kept):
            raise TapCut("PANIC came from the window or another session")
    except (Exception, KeyboardInterrupt) as e:
        out.write(f"stopped: {cp.why(e)}\n")
        # What the app refused began nothing, and a tap that somebody cut is over: a PANIC would stop what
        # they play. A restore for a refused change would take back one that is not ours.
        if "play_trajectory" in begun and not isinstance(e, TapCut) and not cp.control_lost(client):
            base.clean_up(client, False, out)
        cp.put_back(client, begun, out, sleep)
        raise
    cp.restore(client, out)
    fit(client, kept["saved_wav"], name, out)


def main(argv=None):
    ap = argparse.ArgumentParser(description="A tap becomes an instrument")
    ap.add_argument("--dry-run", action="store_true", help="ask what each call would do and play nothing")
    ap.add_argument("--as", default=NAME, dest="kept", help=f"the name its sounds are kept under ({NAME})")
    ap.add_argument("--name", default=None, help="also record it with record_session, under this new name")
    ap.add_argument("--print", action="store_true", dest="show", help="print the calls as JSON and connect to nothing")
    a = ap.parse_args(argv)
    if a.show:
        cp.main(clip(a.kept), ["--print"])
        return

    def go(client):
        kept = is_kept(client, a.kept)
        if a.dry_run and not kept:
            for c in tap_calls():
                client.call(c.tool, dict(c.args, dry_run=True))
            sys.stdout.write(f"nothing is kept under {a.kept} yet. The tap is accepted, and the ten seconds can be "
                             "checked once it has been made\n")
        elif a.dry_run:
            rp.dry_run(client, clip(a.kept))
        else:
            if not kept:
                make(client, a.kept)
            rp.play(client, clip(a.kept), a.name)
    rp.run(go)


if __name__ == "__main__":
    main()
