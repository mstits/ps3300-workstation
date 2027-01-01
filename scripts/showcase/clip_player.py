"""What the ten second clips of this folder share: a call list, its dry run, and playing it on a
running workstation (127.0.0.1:3300/mcp) with the way back to the sound that was there.

A clip is a Clip: a name, a line on what it shows, the view to open first, and its calls. Each
call has a time in seconds from the start. The calls before the first note set the whole sound, so a
clip sounds the same whatever patch is live. One value in a call may be "$export": the path that the last
export_gesture of the clip wrote. A play_trajectory marked "$tuned" has its tuning knobs moving around the
tuning that the clip's set_microtuning left.

Each way a clip can end:

- Not started. A job, a trajectory, a MIDI file or a Stage mode is on. It goes on, and nothing of the clip
  is sent.
- Done. The recording stops and the sound from before goes back.
- The app refuses a call before the clip made a sound, because something came on since the look. What plays
  goes on: no PANIC is sent. The recording and the change of sound that the clip itself made are undone.
- The window or another session has control by the time a call is refused. What plays then is theirs, so no
  PANIC is sent. The clip stops its own loop and its own recording.
- Anything else once the clip sounds, Ctrl-C included: PANIC on a session of its own, and the recording
  stops. A start whose answer got lost counts here, since the sound may be on.

All but Done end in an error that says what happened. One thing is not noticed: PANIC from another session
while the clip plays. The sound that was on stops, the later calls still go out, and it ends as Done.

The connection, the check before the first note, the waits and the PANIC are the ones of
thirty_six_strings.py.
"""
import argparse
import collections
import json
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import thirty_six_strings as base  # noqa: E402

PANELS = ("panel_1", "panel_2", "panel_3")
PITCH = ("C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B")
# The tools of the clips that can say what they would do and do nothing.
HAS_DRY_RUN = {"apply_semantic_patch", "play_trajectory", "run_swarm", "play_midi_file"}
# The calls of the clips that start something which sounds on after the answer. Of the looper's only a press does.
SOUNDING = {"play_trajectory", "run_swarm", "play_midi_file", "looper", "replay_voice"}
# The calls that change the sound that was there. A glide is a play_trajectory without notes.
CHANGING = {"apply_semantic_patch", "set_microtuning", "glide"}
# How long a glide of the volumes takes, and how long after set_quietly begins the clip's sound stands.
GLIDE_S = 0.5
READY_S = 1.3

Call = collections.namedtuple("Call", "at tool args what")
Clip = collections.namedtuple("Clip", "name shows view calls ends_at")

# Every control of a panel at rest: no modulation, no resonance, a sawtooth at 8'.
REST_PANEL = {
    "sg_waveform": "sawtooth", "sg_pwm_intensity": 0.5, "fine_cents": 0.0, "coarse_semitones": 0.0,
    "scale": "ft8", "sg_mod_reverse": False, "sg_mod_on": False, "sg_mod_mg1": 0.0, "sg_mod_ext": 0.0,
    "cutoff": 0.45, "peak": 0.15, "kbd_filter_balance": 0.0, "expand": 0.0, "cutoff_mod_on": False,
    "cutoff_mod_mg1": 0.0, "cutoff_mod_ext": 0.0, "em_attack": 0.1, "em_decay": 0.6, "em_sustain": 0.8,
    "em_release": 0.4, "kbd_volume_balance": 0.0, "reso_intensity": 0.0, "reso_1": 0.4, "reso_2": 0.55,
    "reso_3": 0.72, "reso_mg2_mod_on": False, "amp_mod": 0.0, "amp_mod_on": False,
    "mg1_waveform": "triangle", "mg1_freq": 0.3, "mg2_freq": 0.05, "temperament_cents": [0.0] * 12,
}


def whole_sound(panels, volumes, on=(True, True, True), tuning=True):
    """A patch that names every control of the three panels and the mixer's three channels: REST_PANEL
    with what `panels`, three dicts, says instead. A control left out would keep what the player's sound
    has there: in the first take on the synth a tremolo nobody asked for came in that way. Without `tuning`
    the 12 tuning knobs are left out, for a clip whose next call sets them and for a run, which leaves
    the instrument's tuning alone."""
    patch = {name: dict(REST_PANEL, **over) for name, over in zip(PANELS, panels)}
    if not tuning:
        for cell in patch.values():
            del cell["temperament_cents"]
    patch["mixer"] = {}
    for i in range(3):
        patch["mixer"][f"ch{i + 1}_volume"] = volumes[i]
        patch["mixer"][f"ch{i + 1}_on"] = on[i]
    return patch


def glide(at, volumes, what):
    """The mixer's three volumes go to `volumes` from wherever they are, in GLIDE_S. No note sounds."""
    return Call(at, "play_trajectory", {"trajectory": {
        "name": "Volumes", "duration_ms": int(GLIDE_S * 1000),
        "keyframes": [{"time_norm": 1.0, "easing": "linear", "patch_target": {
            "mixer": {f"ch{i + 1}_volume": v for i, v in enumerate(volumes)}}}]},
        "rationale": "The volumes move without a thump"}, what)


def set_quietly(at, patch, name, rationale, what):
    """The calls that set a clip's sound: the volumes go down, `patch` goes in, and its volumes come up. A
    volume that jumps leaves a low thump even with no key down. The sound stands READY_S after `at`."""
    volumes = [patch["mixer"][f"ch{i}_volume"] for i in (1, 2, 3)]
    quiet = dict(patch, mixer=dict(patch["mixer"], ch1_volume=0.0, ch2_volume=0.0, ch3_volume=0.0))
    return [glide(at, (0.0, 0.0, 0.0), "the volumes down"),
            Call(round(at + GLIDE_S + 0.05, 3), "apply_semantic_patch", {"patch": quiet, "patch_name": name, "rationale": rationale}, what),
            glide(round(at + GLIDE_S + 0.25, 3), volumes, "the volumes up")]


def is_glide(tool, args):
    """Whether a call only moves volumes before the music: it changes the sound and makes none."""
    return tool == "play_trajectory" and not args["trajectory"].get("audition_notes")


def tuning_to_zero(at):
    """The last call of a clip whose tuning knobs went at 10 bits: it sends all 36 again on the coarser
    steps a control change can reach. Without it one knob stayed 4 of 1023 off after the undo, on the
    software synth."""
    return Call(at, "set_microtuning", {"mode": "custom_cents", "custom_cents": [0.0] * 12}, "all 36 tuning knobs to zero")


def note_events(notes, length_s, at_end="release"):
    """audition_notes for `notes`, each (panel 1 to 3 or None, start_s, end_s, keys). A note that ends
    with the gesture has no release of its own: the gesture lets go of it."""
    out = []
    for panel, start, end, keys in notes:
        for when, action in ((start, "hold"), (end, "release")):
            if action == "release" and end >= length_s:
                continue
            e = {"time_norm": round(when / length_s, 5), "notes": list(keys), "action": action}
            if panel is not None:
                e["panel"] = panel
            out.append(e)
    # At one moment a release goes before a hold, so that a key played again is struck again.
    return sorted(out, key=lambda e: (e["time_norm"], e["action"] == "hold"))


def tuned(gesture, knobs):
    """`gesture` with its tuning knobs moving around `knobs`, three rows of twelve cents, and not around zero."""
    def over(patch):
        return {part: dict(cell, temperament_cents=[round(max(-100.0, min(100.0, a + b)), 2) for a, b in
                                                    zip(cell["temperament_cents"], knobs[PANELS.index(part)])])
                if "temperament_cents" in cell else cell for part, cell in patch.items()}
    return dict(gesture, keyframes=[dict(k, patch_target=over(k["patch_target"])) for k in gesture["keyframes"]])


def filled(args, export, knobs=None):
    """`args` with "$export" replaced by the path the clip's export_gesture wrote, and with a gesture that is
    marked "$tuned" moving around the tuning that `knobs` has."""
    out = {k: export if v == "$export" else v for k, v in args.items() if k != "$tuned"}
    if args.get("$tuned") and knobs:
        out["trajectory"] = tuned(out["trajectory"], knobs)
    return out


def tuning_knobs(client):
    """Where the 36 tuning knobs stand, in cents, a row a panel."""
    return [p["temperament_cents"] for p in client.call("get_synth_status_and_patch", {})["patch"]["panels"]]


def dry_run(client, clip, out=sys.stdout):
    """Ask each call that has a dry run what it would do. Nothing plays, nothing is written."""
    out.write(f"{clip.name}: {clip.shows}\nOpen first: {clip.view}\nDry run: nothing plays and nothing is written.\n")
    results = []
    for c in clip.calls:
        if c.tool not in HAS_DRY_RUN or "$export" in c.args.values():
            out.write(f"{c.at:6.2f} s  {c.tool:<21} {c.what} (not called in a dry run)\n")
            continue
        r = client.call(c.tool, dict(filled(c.args, None), dry_run=True))
        results.append(r)
        out.write(f"{c.at:6.2f} s  {c.tool:<21} {c.what}: accepted\n")
    return results


def last_stop(client):
    """(when, level) of the level guard's last stop, or None. The calls of a clip answer before the
    sound ends, so a clip the guard cut short looks like one that played, but for this."""
    trip = (client.call("get_synth_status_and_patch", {}).get("audio_hub") or {}).get("last_guard_trip")
    return (trip["at_unix_ms"], trip["level_dbfs"]) if trip else None


def nothing_else_plays(client):
    """Raise when the app plays something already. A trajectory would end a run that is on, and a sound
    laid under it would change it. voice_to_gesture works on files and makes no sound."""
    now = client.call("get_synth_status_and_patch", {})
    on = [f"{j['tool']} ({j['job_id']})" for j in now.get("jobs") or []
          if j.get("state") in ("running", "cancelling") and j["tool"] != "voice_to_gesture"]
    on += [what for field, what in (("trajectory", "a trajectory"), ("midi_playback", "a MIDI file")) if now.get(field)]
    if on:
        raise base.ToolError(f"{on[0]} is playing, so the clip was not started. Stop it, or turn the Stage mode off, "
                             "and start this again. Nothing was played")


def refused(e):
    """Whether the app said no to a call, or to the session before any tool ran, so that the call began
    nothing. An answer that got lost is no refusal: HttpClient raises it from the error that lost it, or
    says "no result"."""
    return isinstance(e, base.SessionLost) or (
        isinstance(e, base.ToolError) and e.__cause__ is None and ": no result: " not in str(e))


def begin(client, tool, args, begun):
    """Make a call that starts or changes something, and keep its name in `begun` unless the app refused
    it. A name that an earlier call put there stays."""
    name = "glide" if is_glide(tool, args) else tool
    first = name not in begun
    begun.add(name)
    try:
        return client.call(tool, args)
    except base.ToolError as e:
        if first and refused(e):
            begun.discard(name)
        raise


def why(e):
    """What stopped it, in words. Ctrl-C brings none."""
    return str(e) or "Ctrl-C"


def control_lost(client):
    """Who took control of the synth from this session, in words. None while this session has it, and None
    when the app does not say, since then what this session started may still be on."""
    try:
        control = client.call("get_synth_status_and_patch", {}).get("control") or {}
    except base.ToolError:
        return None
    if control.get("you_hold_it"):
        return None
    taken = control.get("last_window_takeover") or {}
    if taken and taken.get("from") == control.get("your_session"):
        return f"the window took control ({taken.get('what')})"
    lease = control.get("lease")
    return f"{lease.get('holder')} has control now" if lease else None


def stop_recording(client, begun, out):
    if "record_session" not in begun:
        return
    try:
        client.call("record_session", {"action": "stop"})
    except base.ToolError as e:
        out.write(f"the recording was not stopped: {e}\n")
    begun.discard("record_session")


def restore(client, out):
    """Bring back the sound from before."""
    try:
        client.call("undo_or_redo", {"direction": "restore"})
        out.write("your sound is back\n")
    except base.ToolError as e:
        out.write(f"your sound is not back yet: {e}\nThe button Back to your sound in the window brings it back.\n")


def put_back(client, begun, out, sleep=time.sleep):
    """Bring back the sound from before if something in `begun` changed it."""
    if not begun & CHANGING:
        return
    if "glide" in begun:
        sleep(GLIDE_S)    # one that still moves the volumes would move them over the sound that is back
    restore(client, out)


def let_go(client, begun, out, sleep=time.sleep):
    """End what the clip began and nothing else. The module's text has the cases."""
    lost = control_lost(client) if begun & (SOUNDING | CHANGING) else None
    if begun & SOUNDING and not lost:
        if begun & CHANGING:
            out.write("The button Back to your sound in the window brings back the sound from before.\n")
        base.clean_up(client, "record_session" in begun, out)
        return
    if lost:
        out.write(f"control lost: {lost}. What plays now goes on\n")
    if "looper" in begun:
        # The app lets the session that set a loop going stop it without control of the synth.
        try:
            client.call("looper", {"action": "stop"})
        except base.ToolError as e:
            out.write(f"the loop was not stopped: {e}\n")
    stop_recording(client, begun, out)
    put_back(client, begun, out, sleep)


def play(client, clip, record=None, clock=time.monotonic, sleep=time.sleep, out=sys.stdout):
    """Play the clip, recorded as session `record` when one is named, then put back the sound that was
    there. The module's text has each way it ends."""
    base.preflight(client)
    nothing_else_plays(client)
    begun, export, knobs, stop_before = set(), None, None, last_stop(client)
    try:
        if record:
            begin(client, "record_session", {"action": "start", "name": record, "include_mic": False}, begun)
        t0 = clock()
        for c in clip.calls:
            base.wait_until(client, t0 + c.at, clock, sleep)
            args = filled(c.args, export, knobs)
            if c.tool == "looper" and args["action"] != "press":
                r = client.call(c.tool, args)
            else:
                r = begin(client, c.tool, args, begun)
            if c.tool == "export_gesture":
                export = r["path"]
            if c.tool == "set_microtuning" and any("$tuned" in later.args for later in clip.calls):
                knobs = tuning_knobs(client)
            out.write(f"{c.at:6.2f} s  {c.tool:<21} {c.what}\n")
            out.flush()
        base.wait_until(client, t0 + clip.ends_at, clock, sleep)
        stop = last_stop(client)
        if stop is not None and stop != stop_before:
            raise base.ToolError(f"the level guard stopped the clip: {stop[1]} dBFS at the synth input. Turn the "
                                 "interface's input gain down and play it again")
        if record:
            client.call("record_session", {"action": "stop"})
            begun.discard("record_session")
        client.call("undo_or_redo", {"direction": "restore"})
        out.write("your sound is back\n")
    except (Exception, KeyboardInterrupt) as e:
        out.write(f"stopped: {why(e)}\n")
        let_go(client, begun, out, sleep)
        raise


def main(clip, argv=None):
    ap = argparse.ArgumentParser(description=clip.shows)
    ap.add_argument("--dry-run", action="store_true", help="ask what each call would do and play nothing")
    ap.add_argument("--name", default=None, help="also record it with record_session, under this new name")
    ap.add_argument("--print", action="store_true", dest="show", help="print the calls as JSON and connect to nothing")
    a = ap.parse_args(argv)
    if a.show:
        json.dump([c._asdict() for c in clip.calls], sys.stdout, indent=1)
        sys.stdout.write("\n")
        return
    client = base.HttpClient()
    try:
        if a.dry_run:
            dry_run(client, clip)
        else:
            play(client, clip, a.name)
    finally:
        client.close()
