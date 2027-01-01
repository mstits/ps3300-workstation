"""rate_read.py: play a rate ladder through the app, and count how many of its moves are heard.

rate_ladder.py writes the ladder and its plan. `play` sounds the synth. `read` is offline.

Usage:
  python3 -I scripts/measure/rate_read.py play ladder.mid take.wav [--plan ladder.json]
  python3 -I scripts/measure/rate_read.py read take.wav ladder.json

play needs the app running with the synth connected and its output on the app's synth input. It
  1. refuses unless the status shows nobody playing, twice, WATCH_S apart (`why_busy`);
  2. keeps the patch the status holds, in memory and in <plan>-patch-before.json;
  3. sets LEFT alone to a plain sawtooth, plays the ladder and saves the take with capture_last;
  4. applies the kept patch again and reads it back.
Step 4 runs however 3 ends: done, refused by the app, an error, a key played on the synth, control
lost, the playback stopped by somebody, Ctrl-C, SIGTERM or SIGHUP. Signals after the first are
ignored. It applies the patch itself, never a preset by the name the patch carries: a preset with a
gesture leaves the synth on other values than the ones stored under its name. It sends nothing when
the app holds that patch already, or when the app refused the set-up. Three ends it cannot cover:
kill -9; the person using the app's window, after which the app refuses this session; and a call the
app left unanswered that lands more than SETTLE_S later. The kept file is the way back from the first
two, and the message says so for the second.

What the status cannot show: a knob turned or a preset loaded in the window leaves no time there.
One made during step 1 is seen, an earlier one is not, so ask before playing beside somebody. A
Stage policy running or a take recording from the window is not there either, but the app then
refuses the set-up and nothing is changed. The kept patch is on the 7-bit grid, so a FINE the app had
trimmed at 10 bits returns up to 0.8 cents off.

The last look at the playback comes EDGE_S before its end. A stop after that is not seen by play;
read refuses a take whose note does not last.

read prints, per rung, the moves sent, the moves heard and whether the control was at rest after. It
refuses a take whose note stops before the ladder ends, and says a lane was not read when no rung of
it shows the control moving.
  heard   times the pitch or the level crossed between the rest value and the other one. A move that
          is lost also hides the next, which sets the value already there, so one lost message
          inside a rung takes two from this count.
  rest    NO when the control stayed on the other value after the rung: its last move was lost. The
          first move of the next rung is then silent, and that rung is marked.
The reader sees one value a cycle, 0.48 ms on the ladder's key. Two moves that land closer than that
are not counted, so at 1 to 3 ms a low count is loss, bunching in time, or both.
"""
import argparse
import contextlib
import json
import math
import os
import signal
import sys
import time

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import spike_common as sc  # noqa: E402

# Reading ------------------------------------------------------------------------------------------

LEVEL_STEP_S = 0.00025
MIN_SWING = {"pitch": 20.0, "level": 2.0}  # cents and dB; the notebook's ladders swing 59 cents and 5 dB
MAX_OFF_PITCH = 50.0                       # cents from the key: further is not the ladder's note
NOTE_DROP_DB = 10.0                        # under the level before the first rung, for 5 ms: the note has
#                                            stopped. Twice the volume lane's 5 dB; a deeper lane needs more.


def note_start_ms(x, sr):
    """Start of the first 100 ms of steady sound, to 5 ms."""
    n = sr // 200
    level = np.array([np.mean(x[i:i + n] ** 2) for i in range(0, len(x) - n + 1, n)])
    db = 10 * np.log10(level + 1e-12)
    # 15 dB: noise 25 dB under the note stays out even when the volume lane sat 5 dB down for most of it.
    steady = np.convolve(db > np.percentile(db, 90) - 15, np.ones(20), "valid") >= 19.5
    if len(db) < 20 or not steady.any():
        raise ValueError("no steady sound in the take")
    return float(np.argmax(steady)) * n / sr * 1000


def cycle_edges_ms(x, sr, t0, t1):
    """Times of the waveform's steep zero crossing, one a cycle, between t0 and t1 ms."""
    def inside(k):
        return k[(k > t0 / 1000 * sr) & (k < t1 / 1000 * sr)]

    def slope(k):
        return np.abs(x[k + 1] - x[k])

    up = inside(np.flatnonzero((x[:-1] < 0) & (x[1:] >= 0)))
    down = inside(np.flatnonzero((x[:-1] >= 0) & (x[1:] < 0)))
    if min(len(up), len(down)) < 100:
        raise ValueError("the take holds no note where the plan has one")
    k = max(up, down, key=lambda k: np.median(slope(k)))
    k = k[slope(k) > 0.3 * np.median(slope(k))]  # noise crossing zero on the shallow side is not a cycle
    return (k + x[k] / (x[k] - x[k + 1])) / sr * 1000


def pitch_track(edge):
    """(ms, cents above 1 Hz), one reading a cycle. A cycle that was missed or split is left out."""
    cents = 1200 * np.log2(1000 / np.diff(edge))
    ok = np.abs(cents - np.median(cents)) < 300
    return ((edge[1:] + edge[:-1]) / 2)[ok], cents[ok]


def level_track(x, sr, cycle_ms):
    """(ms, dB) over exactly one cycle, so the waveform itself does not show."""
    n, step = max(round(cycle_ms * sr / 1000), 1), max(round(LEVEL_STEP_S * sr), 1)
    total = np.concatenate([[0.0], np.cumsum(x * x)])
    level = 10 * np.log10(np.maximum(total[n:] - total[:-n], 0)[::step] / n + 1e-12)
    return (np.arange(len(level)) * step + n / 2) / sr * 1000, level


def read_lane(t, v, rungs, min_swing):
    """Moves heard for one lane's rungs. t is ms in the plan's own time."""
    def between(a, b):
        got = v[(t >= a) & (t < b)]
        if not len(got):
            raise ValueError(f"nothing to read at {a:.0f} to {b:.0f} ms of the ladder: is the take cut short?")
        return got

    ends = [r["start_ms"] + r["sent"] * r["gap_ms"] for r in rungs]
    # The level in the still stretch before each rung and after the last one.
    still = [np.median(between(rungs[0]["start_ms"] - 120, rungs[0]["start_ms"] - 20))]
    still += [np.median(between(e + 60, e + 230)) for e in ends]
    # The swing comes from the slowest rung that shows it whole. A rung that lost most of its moves
    # shows none or a part of it. Only a lane in which no rung shows one cannot be read.
    sizes = [np.abs(np.percentile(between(r["start_ms"], e) - s, [10, 90])).max() for r, e, s in zip(rungs, ends, still)]
    if max(sizes) < min_swing:
        return [{"heard": None, "rest": None, "starts_off": False} for _ in rungs]
    whole = [i for i in range(len(rungs)) if sizes[i] >= 0.8 * max(sizes)]
    # Pitch and level rise with the value sent. The levels alone cannot give the sign: a rung that
    # follows a lost last move starts from the other value.
    swing = sizes[max(whole, key=lambda i: rungs[i]["gap_ms"])] * (1 if rungs[0]["other"] > rungs[0]["rest"] else -1)
    # A still stretch is at rest or one swing away. Following it from stretch to stretch keeps a
    # slow drift out of that choice.
    rest, off = [still[0]], [False]
    for level in still[1:]:
        off.append(bool(abs(level - rest[-1] - swing) < abs(level - rest[-1])))
        rest.append(level - swing * off[-1])
    out = []
    for i, r in enumerate(rungs):
        inside = (t >= r["start_ms"] - 15) & (t < ends[i] + 40)
        base = np.interp(t[inside], [r["start_ms"], ends[i]], rest[i:i + 2])
        away, heard = off[i], 0
        for y in (v[inside] - base) / swing:
            if (y > 0.6 and not away) or (y < 0.4 and away):
                away, heard = not away, heard + 1
        out.append({"heard": heard, "rest": not off[i + 1], "starts_off": off[i]})
    if not any(r["heard"] for r in out):
        raise ValueError(f"{rungs[0]['lane']} moves the other way from the plan's values: is this the plan of this take?")
    return out


def check_note_lasts(t, level, plan):
    """Raise unless the note sounds from its start to the end of the ladder. What follows a note that
    stopped would read as lost moves. t is ms in the plan's own time."""
    inside = (t >= plan["note_on_ms"] + 20) & (t < plan["end_ms"] - 20)
    t, level = t[inside], level[inside]
    floor = np.percentile(level[t < plan["rungs"][0]["start_ms"]], 90) - NOTE_DROP_DB
    n = max(round(5 / (t[1] - t[0])), 1)
    loudest = level[:len(level) // n * n].reshape(-1, n).max(axis=1)
    gone = np.flatnonzero(loudest < floor)
    if len(gone):
        raise ValueError(f"the note stops at {t[gone[0] * n]:.0f} ms of a ladder of {plan['end_ms']} ms: no loss can be read from it")


def read_take(x, sr, plan):
    """The plan's rungs with `heard`, `rest` and `starts_off` added. heard and rest are None when no
    rung of the lane shows the control moving, so nothing can be said of what was lost."""
    zero = note_start_ms(x, sr) - plan["note_on_ms"]
    edge = cycle_edges_ms(x, sr, zero + plan["note_on_ms"] + 100, zero + plan["end_ms"] - 10)
    before = edge[edge < zero + plan["rungs"][0]["start_ms"] - 20]
    if len(before) < 10:
        raise ValueError("the note does not sound before the first rung")
    off = 1200 * math.log2(1000 / np.median(np.diff(before)) / sc.key_hz(plan["key"], plan["footage"]))
    if abs(off) > MAX_OFF_PITCH:
        raise ValueError(f"the take reads {off:+.0f} cents from key {plan['key']}: not the ladder, or too noisy to read")
    tracks = {"pitch": pitch_track(edge), "level": level_track(x, sr, np.median(np.diff(edge)))}
    check_note_lasts(tracks["level"][0] - zero, tracks["level"][1], plan)
    out = []
    for lane in dict.fromkeys(r["lane"] for r in plan["rungs"]):
        rungs = [r for r in plan["rungs"] if r["lane"] == lane]
        t, v = tracks[rungs[0]["reader"]]
        got = read_lane(t - zero, v, rungs, MIN_SWING[rungs[0]["reader"]])
        out += [{**r, **g} for r, g in zip(rungs, got)]
    return out


def table(rows):
    lines = []
    for r in rows:
        sent = f"{r['lane']:<7} every {r['gap_ms']:>3} ms: sent {r['sent']:>3}"
        if r["heard"] is None:
            lines.append(f"{sent}, not read: no rung of this lane shows the control moving")
            continue
        note = "  (began off rest, so its first move is silent)" if r["starts_off"] else ""
        lines.append(f"{sent}, heard {r['heard']:>3}, rest {'yes' if r['rest'] else 'NO'}{note}")
    return "\n".join(lines)


# Playing ------------------------------------------------------------------------------------------

QUIET_S = 600       # how long since the last key or use of the window counts as nobody there
WATCH_S = 10        # between the two looks before anything sounds
POLL_S = 1.0        # between looks while the ladder plays
EDGE_S = 0.2        # the last look comes this long before the end: inside the last rung's 250 ms of rest
TAIL_S = 1.0        # after the last note
LEAD_S = 3.0        # kept before the ladder
REWIND_S = 60       # the app keeps this much sound (REWIND_SECONDS, crates/ps3300-audio/src/hub.rs)
SETTLE_S = 1.0      # for a call that got no answer to land before the patch is looked at
PUT_BACK_TRIES = 3
SETUP_NAME = "Rate ladder"                                # the patch's name while the ladder plays
JOB_ENDED = ("done", "failed", "cancelled", "stopped")    # JobState, crates/ps3300-mcp/src/jobs.rs
LEFT_BEHIND = "{} is left from a run that did not finish putting the patch back. Apply it or move it first"


class Refused(RuntimeError):
    """Nothing was played or changed."""


def why_busy(st, now):
    """Every reason in a status not to play now, [] when it shows nobody at the synth. A field that is
    missing is a reason: absence of an answer is not an answer."""
    try:
        keys, control, why = st["keyboard_notes_seen"], st["control"], []
        if st["connection"]["state"] != "connected" or st["demo"]:
            why.append("no PS-3300 connected")
        if keys["held"]:
            why.append(f"keys held on the synth: {keys['held']}")
        if keys["last"] and now - keys["last"]["received_ms"] / 1000 < QUIET_S:
            why.append(f"a key was played {now - keys['last']['received_ms'] / 1000:.0f} s ago")
        if st["held_notes"]:
            why.append(f"notes held by the app: {st['held_notes']}")
        for what in ("trajectory", "midi_playback"):
            if st[what]:
                why.append(f"{what} {st[what]['name']} is playing")
        # The app counts a job as running until it has ended, one being cancelled included.
        running = [f"{j['tool']} ({j['state']})" for j in st["jobs"] if j["state"] not in JOB_ENDED]
        if running:
            why.append(f"jobs running: {', '.join(running)}")
        if control["lease"] and not control["you_hold_it"]:
            why.append(f"{control['lease']['holder']} has control")
        window = control["last_window_takeover"]
        if window and window["secs_ago"] < QUIET_S:
            why.append(f"the window was used {window['secs_ago']} s ago ({window['what']})")
        if not any(i["role"] == "synth" and i["live"] for i in st["audio_hub"]["inputs"]):
            why.append("the app hears nothing on its synth input")
        return why
    except (KeyError, TypeError) as e:
        return [f"the status does not say whether anybody is playing ({type(e).__name__}: {e})"]


def interrupted(st, since, name=None):
    """Why the ladder must stop now, or None. With a name, that playback must still be there."""
    keys = st["keyboard_notes_seen"]
    if keys["held"] or (keys["last"] and keys["last"]["received_ms"] / 1000 >= since):
        return "a key was played on the synth"
    if not st["control"]["you_hold_it"]:
        return "this session lost control of the synth"
    if name and (st["midi_playback"] or {}).get("name") != name:
        return "the playback stopped early"
    return None


def as_partial(patch):
    """The status's whole patch in the shape apply_semantic_patch takes."""
    left, center, right = patch["panels"]
    return {"panel_1": left, "panel_2": center, "panel_3": right, "mixer": patch["mixer"]}


def differences(a, b, path=""):
    """Fields where two patches differ, as dotted names."""
    if isinstance(a, dict) and isinstance(b, dict):
        return [d for k in sorted(set(a) | set(b)) for d in differences(a.get(k), b.get(k), f"{path}.{k}".lstrip("."))]
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        return [d for i, (x, y) in enumerate(zip(a, b)) for d in differences(x, y, f"{path}.{i}")]
    numbers = all(isinstance(v, (int, float)) and not isinstance(v, bool) for v in (a, b))
    return [] if a == b or (numbers and abs(a - b) < 1e-4) else [path]


def setup_patch(plan):
    """LEFT alone, a plain sawtooth, both lanes at rest (FINE 0 and volume 0.5, CC 64)."""
    whole = sc.base_patch(scale=plan["footage"], cutoff=0.8)
    return {"panel_1": whole["panel_1"], "mixer": {**whole["mixer"], "ch1_volume": 0.5}}


@contextlib.contextmanager
def signals(handler):
    """SIGINT, SIGTERM and SIGHUP go to `handler` inside the block."""
    old = {s: signal.signal(s, handler) for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
    try:
        yield
    finally:
        for s, h in old.items():
            signal.signal(s, h)


def leave(number, _frame):
    """The first signal ends the run. The ones after it are ignored, so they cannot cut short what
    puts the patch back."""
    for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, signal.SIG_IGN)
    raise SystemExit(f"stopped by {signal.Signals(number).name}")


def holds(st, before):
    """Whether the status shows the kept patch. The app trims a name it is given."""
    return (not differences(before["patch"], st["patch"]) and st["rationale"] == before["rationale"]
            and st["patch_name"].strip() == before["patch_name"].strip())


def put_back(synth, before, name, kept, sleep):
    """Stop the ladder if it still plays, apply the patch `before` holds and read it back. Sends
    nothing when the app holds that patch already. A signal does not cut this short."""
    with signals(signal.SIG_IGN):
        for attempt in range(PUT_BACK_TRIES):
            if attempt:
                sleep(1)
            try:
                st = synth.status()
                # Only our own playback: a panic would cut off somebody who plays by now.
                if (st["midi_playback"] or {}).get("name") == name:
                    synth.tool("stop_trajectory_and_panic", {})
                elif holds(st, before):
                    return
                synth.tool("apply_semantic_patch", {"patch": as_partial(before["patch"]), "patch_name": before["patch_name"],
                                                    "rationale": before["rationale"]})
                wrong = differences(before["patch"], synth.status()["patch"])
                if not wrong:
                    return
                problem = f"these fields differ: {', '.join(wrong)}"
            except Exception as e:  # any failure is a reason to try again, then to say so
                problem = str(e)
        raise RuntimeError(f"THE PATCH WAS NOT PUT BACK ({problem}). It is in {kept}, under \"patch\"")


def play(synth, mid, wav, plan, kept, sleep=time.sleep, now=time.time):
    """Play the ladder and save the take. Returns the take's path."""
    end_s = plan["end_ms"] / 1000
    keep_s = LEAD_S + end_s + TAIL_S
    if keep_s > REWIND_S:
        raise Refused(f"the ladder lasts {end_s:.0f} s and the app keeps {REWIND_S} s of sound: fewer lanes or rungs")
    name = os.path.splitext(os.path.basename(mid))[0]
    ask = {"path": os.path.abspath(mid), "channel_routing": True}
    trial = synth.tool("play_midi_file", {**ask, "dry_run": True})
    if trial.get("plan_error"):
        raise Refused(f"play_midi_file: {trial['plan_error']}")

    first = synth.status()
    if why := why_busy(first, now()):
        raise Refused("; ".join(why))
    sleep(WATCH_S)
    since, before = now(), synth.status()
    if why := why_busy(before, since):
        raise Refused("; ".join(why))
    if first["recent_undo"] != before["recent_undo"] or differences(first["patch"], before["patch"]):
        raise Refused(f"the patch changed in the last {WATCH_S} s: somebody is at the synth or the window")

    touched = waiting = False  # whether the patch may have changed, and whether a call is unanswered

    def change(tool, args):
        nonlocal waiting
        waiting = True
        try:
            answer = synth.tool(tool, args)
        except RuntimeError:  # the app answered, with a refusal
            waiting = False
            raise
        waiting = False
        return answer

    def finish():
        if touched:
            if waiting:
                sleep(SETTLE_S)
            put_back(synth, before, name, kept, sleep)
        os.remove(kept)

    def ladder():
        nonlocal touched
        touched = True
        try:
            change("apply_semantic_patch", {"patch": setup_patch(plan), "patch_name": SETUP_NAME})
        except RuntimeError as e:
            st = synth.status()
            # The app sets the name and the patch in one step. Without our name nothing of ours is
            # in, and a patch that differs by now is somebody else's to keep.
            if st["patch_name"] != SETUP_NAME or holds(st, before):
                touched = False
                raise Refused(f"the app refused the set-up: {e}") from None
            raise
        began = now()  # the app's own start lies between here and `sent`
        change("play_midi_file", ask)
        sent, last_look = now(), began + end_s - EDGE_S
        while (at := now()) < last_look:
            sleep(min(POLL_S, last_look - at))
            if why := interrupted(synth.status(), since, name):
                raise RuntimeError(f"stopped: {why}")
        sleep(max(sent + end_s + TAIL_S - now(), 0))
        if why := interrupted(synth.status(), since):
            raise RuntimeError(f"the take was not saved: {why}")
        take = synth.tool("capture_last", {"seconds": keep_s, "save_wav": wav})
        if not take["live"]:
            raise RuntimeError(f"the take is not the ladder: {take.get('warning', 'the input was not live')}")
        return take["saved_wav"]

    with signals(leave):
        # A signal that lands while the file is made waits until the block that removes it is open.
        held = signal.pthread_sigmask(signal.SIG_BLOCK, (signal.SIGINT, signal.SIGTERM, signal.SIGHUP))
        try:  # never over an earlier run's file, which may be the only copy of a patch
            f = open(kept, "x")
        except OSError as e:
            signal.pthread_sigmask(signal.SIG_SETMASK, held)
            if isinstance(e, FileExistsError):
                raise Refused(LEFT_BEHIND.format(kept)) from None
            raise
        try:
            try:
                with f:
                    signal.pthread_sigmask(signal.SIG_SETMASK, held)
                    json.dump({k: before[k] for k in ("patch_name", "rationale", "patch")}, f, indent=1)
                return ladder()
            finally:
                finish()
        except SystemExit:
            # The first signal can land in `finish` itself. No later one is let through.
            if os.path.exists(kept):
                finish()
            raise


def main(argv=None, connect=sc.Synth):
    ap = argparse.ArgumentParser(description="Play a rate ladder through the app, or count the moves in a take of one.")
    sub = ap.add_subparsers(dest="what", required=True)
    p = sub.add_parser("play", help="sounds the synth; only while nobody is playing")
    p.add_argument("mid")
    p.add_argument("wav", help="the take's name, saved in the app's recordings folder")
    p.add_argument("--plan", help="default: the MIDI file's name with .json")
    r = sub.add_parser("read", help="offline")
    r.add_argument("wav")
    r.add_argument("plan")
    a = ap.parse_args(argv)
    try:
        if a.what == "read":
            with open(a.plan) as f:
                plan = json.load(f)
            print(table(read_take(*sc.read_wav(a.wav), plan)))
            return 0
        plan_path = a.plan or os.path.splitext(a.mid)[0] + ".json"
        with open(plan_path) as f:
            plan = json.load(f)
        if not a.wav.endswith(".wav"):
            raise Refused(f"the take's name must end in .wav, not {a.wav}")
        if os.path.exists(os.path.join(sc.recordings_dir(), a.wav)):
            raise Refused(f"{a.wav} exists already: give the take a new name")
        kept = os.path.splitext(os.path.abspath(plan_path))[0] + "-patch-before.json"
        if os.path.exists(kept):
            raise Refused(LEFT_BEHIND.format(kept))
        synth = connect()
        try:
            print(f"take: {play(synth, a.mid, a.wav, plan, kept)}\nthe patch is back")
        finally:
            synth.mcp.close(synth.sid)
        return 0
    except Refused as e:
        print(f"refused, nothing played or changed: {e}", file=sys.stderr)
    except (RuntimeError, ValueError, OSError) as e:
        print(f"failed: {e}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
