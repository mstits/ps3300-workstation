"""Play "Thirty-Six Strings" on the PS-3300 FS and record it with record_session, so the take has
a manifest. 15 minutes, three movements (see thirty_six_strings_score.py):

  I    Glide     0:00  all 36 TEMPERAMENT pots step from 12-TET to 7-limit JI on C under a held chord
  II   Rotation  2:30  the progression on the rotating tuning buffer (play_midi_file adaptive_ji, 7-limit)
  III  Pulse     9:30  CENTER beats against RIGHT an octave below at 60 BPM (hold_beating_drone), and
                       from 11:00 LEFT plays the melody in fixed 7-limit JI over the pair, after
                       at least a minute of the locked pair alone

Panel plan and its trade-off: a beat-locked pair needs two panels (FINE moves every note of a panel,
so the servo trims one panel against another), and the rotating buffer needs at least two (one
sounds while the other retunes in silence). Three panels cannot hold both at once, so the
progression has all three panels to itself in II and stops when the pair starts in III; the free
panel in III carries a melody over the drone in one fixed tuning, which a line over a tonic drone
needs. One panel alone cannot rotate: retuning it under its own notes is the in-place adaptive JI
the roadmap cut list rules out.

    python3 -I scripts/showcase/thirty_six_strings.py --dry-run
    python3 -I scripts/showcase/thirty_six_strings.py [--name SESSION] [--smf PATH]

--dry-run calls only the dry_run variants (set_microtuning, play_midi_file, hold_beating_drone),
plays and records nothing, and prints the plan with the tolerances. Both need the app running with
its window, and the folder of the score's MIDI file allowed as the input folder in Settings for
this launch. A real run makes the MIDI file's dry runs before it records or moves a knob, and stops
there when one is refused. It also needs the synth connected in multi-channel mode, a sustained
patch with no MG on pitch on all three panels (LEFT at CENTER's footage), and a calibrate_tuning
right before the take: under a pot law table each key's offset drifts by up to about 1 cent over
minutes, and the piece does not recalibrate inside the take.

The run keeps one MCP session: every wait pings it at least once a minute (KEEP_ALIVE_EVERY_S),
a request answered 404 goes once more on a new session, and the PANIC and recording stop after
an error go on a session of their own.
"""
import argparse
import json
import math
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(os.path.dirname(HERE), "measure"))

import thirty_six_strings_score as score  # noqa: E402

GLIDE_STEPS = 24
# The just chord the glide arrives at holds at least JI_HOLD_MIN_S before movement I's chord ends
# (score.GLIDE_END_S, 146 s). At 6 s a step the last went at 144 s and the chord sounded 2 s on
# 2026-12-10; at 5.5 s the last goes at 132 s and it sounds 14 s, the piece still 15:00.
JI_HOLD_MIN_S = 8.0
GLIDE_EVERY_S = 5.5
STOP_AT_S = score.PIECE_S + 4.0
DRONE_TEMPO_BPM = 60.0
DRONE_THROBS_PER_BEAT = 1.0
# The drone ends before the piece does: minutes from its start to PIECE_S, rounded down.
DRONE_MINUTES = math.floor((score.PIECE_S - score.DRONE_START_S - 1.0) / 60.0 * 100.0) / 100.0

# Figures the tolerances come from, each with its source.
POT_STEP_CENTRE = 1.58    # crates/ps3300-core/src/beats.rs, POT_CC_STEP_CENTS_MEASURED doc: within about 19
                          # cents of the centre the 2026-12-09 pot readings sound 0.994 of what is sent
POT_STEP_AVERAGE = 1.48   # reference/measured-response.md, Phase 0 spike (b): 127 steps of the pot
CURVE_MEASURED_TO = -18.86  # crates/ps3300-core/src/curves.rs TEMPERAMENT_POT: last inner point below 0
# The table the workstation reads at startup (crates/ps3300-core/src/pot_law.rs InUse::startup):
# the file PS3300_POT_LAW names, else this one.
POT_LAW_TABLE = os.environ.get("PS3300_POT_LAW") or os.path.join(
    os.path.dirname(os.path.dirname(HERE)), "reference", "calibration", "pot_law.json")


def cc_to_ten_bit(v):
    """The 10-bit value CC v sets on the synth, as crates/ps3300-core/src/codec.rs cc_to_ten_bit:
    bit replication, (v << 3) | (v >> 4)."""
    return (v << 3) | (v >> 4)


def ten_bit_cents(x):
    """Cents a pot at 10-bit value x stands for, +/-100 travel, as codec::ten_bit_to_bipolar reads
    it: each CC step split evenly over the 10-bit values between two CCs, 0 cents on 516."""
    x = min(max(x, 0), 1023)
    i = max(0, min(126, x * 127 // 1023))
    while i > 0 and cc_to_ten_bit(i) > x:
        i -= 1
    while i < 126 and cc_to_ten_bit(i + 1) <= x:
        i += 1
    a, b = cc_to_ten_bit(i), cc_to_ten_bit(i + 1)
    c = i + (x - a) / (b - a)
    return (c - 64) / 63 * 100.0 if c >= 64 else (c - 64) / 64 * 100.0


def pot_law_measured_to(table_path=POT_LAW_TABLE):
    """The lowest pot, cents sent, the pot law the workstation plans with has a reading at, and
    where that comes from. The workstation plans with the table it read at startup (POT_LAW_TABLE)
    when one read, else with the shipped curve, whose last
    inner point below 0 is -18.86; past a table's low end the curve's shape continues, so the
    lower of the two holds. The table (format ps3300-pot-law/2) lists levels per panel and per
    pot; a panel's low end is the highest first value over its levels and its pots', and the
    showcase plays every panel, so the highest panel's holds, and the curve's for a panel left out."""
    try:
        with open(table_path) as f:
            panels = json.load(f)["panels"]
        lows = {name: max(lv[0][0] for lv in [p["levels"]] + [q["levels"] for q in p.get("pots", {}).values()])
                for name, p in panels.items()}
    except (OSError, ValueError, KeyError, IndexError, TypeError, AttributeError):
        return CURVE_MEASURED_TO, "curves.rs TEMPERAMENT_POT: one straight line from there to -100, no reading inside"
    if len(lows) < 3:
        return CURVE_MEASURED_TO, ("pot_law.json leaves a panel to the curve, whose point -18.86 is its last reading; "
                                   "one straight line from there to -100")
    low = max(lows.values())
    cents = ten_bit_cents(low)
    if cents >= CURVE_MEASURED_TO:
        return CURVE_MEASURED_TO, (f"pot_law.json reads down to {cents:.2f}, the curve's point -18.86 below it; "
                                   "one straight line from there to -100")
    return round(cents, 2), f"pot_law.json, its lowest 10-bit value on every panel {low}; the curve's shape below it, no reading inside"


POT_LAW_MEASURED_TO, POT_LAW_SOURCE = pot_law_measured_to()
FINE_CC_STEP = 200.0 / 127.0  # crates/ps3300-core/src/beats.rs FINE_CC_STEP_CENTS
FINE_TEN_BIT_STEP = 200.0 / 1023.0  # beats.rs FINE_TEN_BIT_STEP_CENTS
FINE_TEN_BIT_MEASURED = "0.188 to 0.194"  # reference/measured-response.md, 2026-12-10 beat-lock servo:
                                          # 10-bit FINE steps inside one CC step, against 0.1955 predicted
POT_TEN_BIT_STEP = 200.0 / 1023.0  # codec::bipolar_to_ten_bit, +/-100 cents over 0 to 1023: what a
                                   # pot_resolution fine dump sends
POT_TEN_BIT_FIT = "0.233 cents RMS, against 0.336 for 7-bit rounding"  # reference/measured-response.md,
                                   # 2026-12-10 reruns: adaptive_ji notes fit to the pots sent at 10 bits


class ToolError(Exception):
    pass


class SessionLost(ToolError):
    """The server answered 404: it no longer knows the session, and a fresh one did not help."""


# The server drops an MCP session that sends nothing for its keep-alive: 300 s before 2026-12-10
# (rmcp 3.12.1, SessionConfig::DEFAULT_KEEP_ALIVE, which crates/ps3300-mcp/src/http.rs used), 30
# minutes since (http.rs SESSION_KEEP_ALIVE). The piece waits 420 s between movement II's start and
# movement III's first call, so every wait pings at least this often, whichever server answers.
KEEP_ALIVE_EVERY_S = 60.0


class HttpClient:
    """The workstation's MCP endpoint through scripts/measure/mcp.py. A request the server answers
    with 404 (rmcp's "Session not found": the session expired or the server restarted) is sent
    once more on a new session. rmcp answers that 404 before any tool runs, so the retry cannot
    run a call twice."""

    def __init__(self):
        import mcp  # scripts/measure/mcp.py
        self._mcp = mcp
        self._sid = mcp.session()
        self.reopened = 0

    def _send(self, what, send):
        """send(session id), and once more on a new session after a 404."""
        import urllib.error
        for attempt in (1, 2):
            try:
                return send(self._sid)
            except urllib.error.HTTPError as e:
                with e:
                    body = e.read().decode("utf-8", "replace").strip() if e.fp else ""
                if e.code != 404:
                    raise ToolError(f"{what}: the server answered HTTP {e.code} {e.reason}: {body}") from e
                lost = (f"{what}: the server answered 404 ({body or e.reason}) for session {self._sid}: it no longer "
                        f"knows the session, which it drops after its keep-alive with no request, or on a restart")
                if attempt == 2:
                    raise SessionLost(f"{lost}. That was on a session opened for the retry; nothing was sent") from e
                try:
                    self._sid = self._mcp.session()
                except (OSError, ValueError) as e2:
                    raise SessionLost(f"{lost}, and a new session did not open: {e2}") from e2
                self.reopened += 1
            except (OSError, ValueError) as e:
                # A refused or dropped connection, a timeout (all OSError) or an answer that is not JSON.
                raise ToolError(f"{what}: no answer from the server: {e}") from e

    def keep_alive(self):
        """An MCP ping, which the server answers without touching the synth, so the session stays."""
        self._send("ping", lambda sid: self._mcp.post({"jsonrpc": "2.0", "id": 3, "method": "ping"}, sid))

    def fresh(self):
        """A client on a session of its own, for the cleanup after an error."""
        return HttpClient()

    def call(self, tool, args):
        # A tool call waits mcp.TOOL_TIMEOUT_S for its answer, not the quick limit pings use.
        res = self._send(tool, lambda sid: self._mcp.call(sid, tool, args, timeout=self._mcp.TOOL_TIMEOUT_S))
        if res is None or "result" not in res:
            raise ToolError(f"{tool}: no result: {res}")
        result = res["result"]
        text = "".join(c.get("text", "") for c in result.get("content", []) if c.get("type") == "text")
        if result.get("isError"):
            raise ToolError(f"{tool}: {text}")
        try:
            return json.loads(text)
        except ValueError:
            return {"text": text}

    def close(self):
        self._mcp.close(self._sid)


# The plan ----------------------------------------------------------------------------------------

def glide_cents(k):
    """The pots' offsets at glide step k of GLIDE_STEPS: k/GLIDE_STEPS of the way to 7-limit JI."""
    return [round(c * k / GLIDE_STEPS, 3) for c in score.ji7_cents()]


def microtuning(k):
    return {"mode": "custom_cents", "custom_cents": glide_cents(k), "apply_pot_law": True, "use_calibration": True}


def window(movement):
    start, end = score.MOVEMENTS[movement]["window"]
    return start, end


def steps(smf_path, session):
    """Every call of the piece as (t_s, movement, tool, args, has_dry_run, what), in time order."""
    out = [(0.0, "I", "record_session", {"action": "start", "name": session, "include_mic": False}, False,
            "start the recording; the manifest logs every call below")]
    out.append((0.0, "I", "set_microtuning", microtuning(0), True, "12-TET, calibrated"))
    start, end = window("I")
    out.append((0.0, "I", "play_midi_file", {"path": smf_path, "start_s": start, "end_s": end}, True,
                "the glide chord on all three panels"))
    for k in range(1, GLIDE_STEPS + 1):
        out.append((k * GLIDE_EVERY_S, "I", "set_microtuning", microtuning(k), True, f"glide step {k} of {GLIDE_STEPS}"))
    start, end = window("II")
    out.append((start, "II", "play_midi_file",
                {"path": smf_path, "start_s": start, "end_s": end, "tuning": "adaptive_ji", "ji_limit": 7}, True,
                "the progression on the rotating buffer, all three panels"))
    start, end = window("III")
    out.append((start, "III", "set_microtuning", microtuning(GLIDE_STEPS), True,
                "all 36 pots back to 7-limit JI on C after the rotation"))
    drone = {
        "notes": [dict(score.DRONE_AGAINST), dict(score.DRONE_TRIM)],
        "trim_panel": score.DRONE_TRIM["panel"],
        "against_panel": score.DRONE_AGAINST["panel"],
        "tempo_bpm": DRONE_TEMPO_BPM,
        "throbs_per_beat": DRONE_THROBS_PER_BEAT,
        "minutes": DRONE_MINUTES,
    }
    out.append((score.DRONE_START_S, "III", "hold_beating_drone", drone, True,
                "CENTER C4 against RIGHT C3, locked at 60 BPM"))
    out.append((score.MELODY_START_S, "III", "play_midi_file",
                {"path": smf_path, "start_s": score.MELODY_START_S, "end_s": end,
                 "groups": {f"panel_{score.MELODY_PANEL}": [score.TRACK_MELODY]}}, True,
                "the melody on LEFT alone, alongside the pair"))
    out.append((STOP_AT_S, "III", "record_session", {"action": "stop"}, False, "close the stems, write manifest.json"))
    return sorted(out, key=lambda s: s[0])


def sound_seconds():
    """Seconds of sound each take asks the governor for, as the plan lays them out."""
    glide = score.GLIDE_END_S - score.GLIDE_START_S
    chords = score.progression_chords()
    rotation = chords[-1][0] + chords[-1][1] - chords[0][0]
    notes = score.melody_notes()
    melody = notes[-1][0] + notes[-1][1] - notes[0][0]
    return {"glide": glide, "rotation": rotation, "drone": DRONE_MINUTES * 60.0, "melody": melody}


# Tolerances --------------------------------------------------------------------------------------

def key_hz(key):
    """A key's fundamental at 4', where it sounds at its MIDI pitch (reference/measured-response.md,
    Pitch: 4' gives 216.6 Hz for A3, about 27 cents flat of 220; 8' sounds one octave lower)."""
    return 440.0 * 2.0 ** ((key - 69) / 12.0)


def ratio_over(root_key, key):
    """A key's 7-limit just ratio over the chord's root, octaves included, as (n, d)."""
    n, d = score.RATIOS_7_LIMIT[(key - root_key) % 12]
    return n * 2 ** ((key - root_key) // 12), d


def residual_beat_hz(low_key, high_key, error_cents, root_key=None):
    """Beat of the lowest coincident partials of two chord notes in just intonation when the
    interval is `error_cents` off, at 4'. Both notes are tuned as ratios over the chord's root
    (`root_key`, the lower note when not given), so a pair above the root beats at the ratio of
    their two ratios: F4 and B5 over G3 are 7/4 and 5, so 20/7, F4's 20th partial."""
    root = low_key if root_key is None else root_key
    (nh, dh), (nl, dl) = ratio_over(root, high_key), ratio_over(root, low_key)
    n, d = nh * dl, dh * nl
    g = math.gcd(n, d)
    n, d = n // g, d // g
    partial = key_hz(low_key) * n
    return partial * (2.0 ** (error_cents / 1200.0) - 1.0)


PANEL_NAMES = {1: "LEFT", 2: "CENTER", 3: "RIGHT"}


def pots_past_the_law(placements):
    """Where a pot is sent below the pot law's last reading, from the plan as built: movements I
    and III hold 7-limit JI on C on every panel, and movement II's pots are the ones each placement
    of the play_midi_file dry run sends (`plan.tuning.placements`, calibration included), read for
    the keys the chord sounds. Before 2026-12-10 the row read JI on C only and missed movement II,
    where the rotation roots each chord on its own bass (F at 7/4 over G on RIGHT sends about -33)."""
    on_c = [f"{name} at {n}/{d}" for name, c, (n, d) in zip(PITCH_NAMES, score.ji7_cents(), score.RATIOS_7_LIMIT)
            if c < POT_LAW_MEASURED_TO]
    parts = [f"I and III, JI on C before the calibration: {', '.join(on_c) or 'none'}"]
    if placements is None:
        parts.append("II: not known, the play_midi_file dry run listed no placements")
        return "; ".join(parts)
    pots, seen = {}, {}
    for c in placements:
        panel = c.get("panel")
        if c.get("temperament_cents"):
            pots[panel] = c["temperament_cents"]
        sent = pots.get(panel)
        if sent is None or c.get("root_key") is None:
            continue
        root = c["root_key"]
        for key in sorted(set(c.get("keys", []))):
            cents = sent[key % 12]
            if cents < POT_LAW_MEASURED_TO:
                n, d = score.RATIOS_7_LIMIT[(key - root) % 12]
                where = (panel, PITCH_NAMES[key % 12], f"{n}/{d}", PITCH_NAMES[root % 12])
                seen.setdefault(where, []).append(cents)
    rows = []
    for (panel, name, ratio, over), sent in sorted(seen.items(), key=lambda kv: min(kv[1])):
        span = f"{min(sent):.1f}" if max(sent) - min(sent) < 0.05 else f"{min(sent):.1f} to {max(sent):.1f}"
        rows.append(f"{name} at {ratio} over {over} on {PANEL_NAMES.get(panel, panel)} ({span}, {len(sent)} chords)")
    parts.append(f"II, from the {len(placements)} placements: {', '.join(rows) or 'none'}")
    return "; ".join(parts)


def worst_pair_beat(error_cents=POT_STEP_CENTRE):
    """The fastest residual beat over every pair of every chord of movement II, one pot step off,
    and where: (Hz, (start_s, low_key, high_key)). Every pair, not only against the bass: on
    2026-12-10 the G7 voicing's F4 against B5 (20/7 over G) beat 2.47 to 2.78 Hz in 3 chords, a
    pair the bass-only row never named."""
    worst, where = 0.0, None
    for start, _, keys in score.progression_chords():
        root = keys[0]
        for i, low in enumerate(keys):
            for high in keys[i + 1:]:
                lo, hi = min(low, high), max(low, high)
                if lo % 12 == hi % 12:
                    continue
                b = residual_beat_hz(lo, hi, error_cents, root)
                if b > worst:
                    worst, where = b, (start, lo, hi)
    return worst, where


def tolerances(placements=None):
    """Rows of (what, figure, source) for the plan printout. `placements` are movement II's, from
    the play_midi_file dry run; None when it gave none."""
    worst, worst_chord = worst_pair_beat()
    rows = [
        ("pot step near the centre", f"{POT_STEP_CENTRE:.2f} cents (7-bit)", "beats.rs POT_CC_STEP_CENTS_MEASURED doc"),
        ("pot step over the whole travel", f"{POT_STEP_AVERAGE:.2f} cents", "measured-response.md spike (b)"),
        ("one pot from its target", f"within {POT_STEP_CENTRE / 2:.2f} cents before drift", "half a step"),
        # Movement I sounds every key on all three panels, so its intervals also carry the panels'
        # differences; movement III's melody is one panel against the pair on two others.
        ("one interval inside a panel, movement II only", f"within {POT_STEP_CENTRE:.2f} cents before drift",
         "two pots, half a step each; each chord of II sounds on one panel"),
        ("worst residual beat over every pair of a chord, movement II, at 4'",
         f"{worst:.2f} Hz ({worst / 2:.2f} at 8', {worst / 4:.2f} at 16')",
         f"one step off on keys {worst_chord[1]} and {worst_chord[2]} of the chord at {worst_chord[0]:.0f} s, lowest "
         f"coincident partials of their ratios over the root"),
        ("movement II retunes at 10 bits",
         f"pot_resolution fine (play_midi_file's default for adaptive_ji): {POT_TEN_BIT_STEP:.2f} cents a step sent, "
         f"and the synth follows the pots' low bits",
         f"measured-response.md, 2026-12-10 reruns: notes fit the 10-bit pots at {POT_TEN_BIT_FIT}"),
        ("pot law past its last reading", f"pots sent below {POT_LAW_MEASURED_TO} cents: {pots_past_the_law(placements)}",
         POT_LAW_SOURCE),
        ("FINE by CC", f"{FINE_CC_STEP:.2f} cents a step", "beats.rs FINE_CC_STEP_CENTS"),
        ("FINE at 10 bits", f"{FINE_TEN_BIT_STEP:.2f} cents a step sent, {FINE_TEN_BIT_MEASURED} measured",
         "measured-response.md, 2026-12-10 beat-lock servo"),
        ("drift", "second calibrate_tuning pass within 3 cents over minutes; 10 cents within a day",
         "measured-response.md, Tuning calibration and Phase 1 checks"),
        ("drift under a table", "each key's offset over its level up to about 1 cent over minutes: "
         "calibrate_tuning right before the take", "crates/ps3300-core/src/pot_law.rs, The shipped table"),
    ]
    return rows


PITCH_NAMES = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"]


# Running -----------------------------------------------------------------------------------------

def mmss(t):
    return f"{int(t) // 60}:{int(t) % 60:02d}"


def summarise(tool, args, result):
    """One line from a dry run's result."""
    if not isinstance(result, dict):
        return str(result)
    if "error" in result:
        return f"REFUSED: {result['error']}"
    if tool == "set_microtuning":
        panels = result.get("panels", [])
        cal = [p.get("calibration", {}).get("applied") for p in panels]
        return f"{result.get('cc_count', '?')} CCs would change; calibration applied per panel {cal}"
    if tool == "play_midi_file":
        if "plan_error" in result:
            return f"REFUSED: {result['plan_error']}"
        plan = result.get("plan", {})
        line = f"{plan.get('notes', '?')} notes over {plan.get('duration_s', '?')} s, per panel {plan.get('notes_per_panel')}"
        t = plan.get("tuning")
        if t:
            line += f"; {t.get('chords')} chords, {t.get('retunes')} retunes, {t.get('compromises')} compromises"
            if t.get("pot_resolution"):
                line += f", pot_resolution {t['pot_resolution']}"
        return line
    if tool == "hold_beating_drone":
        target = result.get("target", {})
        coin = result.get("coincidence", {})
        steps_ = result.get("step_sizes", {})
        est = result.get("estimator", {})
        return (f"partial {coin.get('reference_partial')} of panel {result.get('against_panel')} at "
                f"{coin.get('reference_partial_hz')} Hz, detune {target.get('detune_cents')} cents, "
                f"FINE starts at {result.get('start_fine_cents')} through the {result.get('start_from')} "
                f"(live {result.get('live_fine_cents')}); band {est.get('band_hz')} Hz; "
                f"a step moves the rate {json.dumps(steps_)}; fits governor: {result.get('fits_governor')}")
    return json.dumps(result)[:200]


def dry_run(client, plan, out=sys.stdout):
    """Call every step that has a dry_run variant with dry_run true, and print the plan. Steps
    without one (record_session) are listed, not called. Returns the results by step index."""
    results = {}
    out.write("Thirty-Six Strings: dry run. Nothing plays and nothing records. Each dry run reads the patch as it\n"
              "is now, not as the steps before it would leave it.\n\n")
    for i, (t, movement, tool, args, has_dry, what) in enumerate(plan):
        if not has_dry:
            out.write(f"{mmss(t):>6}  {movement:<3} {tool:<20} {what} (no dry_run variant; not called)\n")
            continue
        call = dict(args, dry_run=True)
        try:
            results[i] = client.call(tool, call)
        except ToolError as e:
            results[i] = {"error": str(e)}
        out.write(f"{mmss(t):>6}  {movement:<3} {tool:<20} {what}: {summarise(tool, args, results[i])}\n")
    sound = sound_seconds()
    total = sum(sound.values())
    out.write(f"\nSound asked of the governor: {', '.join(f'{k} {v:.0f} s' for k, v in sound.items())}; "
              f"{total:.0f} s of the 1800 s it allows in any hour (governor.rs Limits::default).\n")
    placements = None
    for i, (_, movement, tool, args, _, _) in enumerate(plan):
        if movement == "II" and tool == "play_midi_file" and args.get("tuning"):
            placements = (((results.get(i) or {}).get("plan") or {}).get("tuning") or {}).get("placements")
    out.write("\nTolerances\n")
    for what, figure, source in tolerances(placements):
        out.write(f"  {what}: {figure}  [{source}]\n")
    return results


def connect():
    """A client on the running app, or an exit that says in one line that none answers."""
    try:
        return HttpClient()
    except (OSError, ValueError) as e:
        import mcp  # scripts/measure/mcp.py
        sys.exit(f"no answer from PS-3300 Workstation at {mcp.URL} ({e}). Start the app with its window, then run "
                 f"this again. Nothing was played or recorded")


def preflight(client):
    """The server answers, the synth is connected and in multi-channel mode; else raise."""
    st = client.call("get_synth_status_and_patch", {})
    state = (st.get("connection") or {}).get("state")
    if state != "connected":
        raise ToolError(f"the synth is not connected (connection state {state}); nothing was played")
    if st.get("midi_mode") != "multi_channel":
        raise ToolError(f"MIDI mode is {st.get('midi_mode')}; the piece needs multi_channel. Nothing was played")


def check_midi_files(client, plan):
    """The server takes every MIDI file step of the plan; else raise. These dry runs play nothing and
    come before the recording starts and before a knob moves: the server refuses a file outside the
    app's own folder until the person allows its folder in Settings, and a first run learns it here."""
    for _, movement, tool, args, _, _ in plan:
        if tool != "play_midi_file":
            continue
        try:
            why = client.call(tool, dict(args, dry_run=True)).get("plan_error")
        except ToolError as e:
            why = str(e)
        if why:
            raise ToolError(f"movement {movement} cannot play {args['path']}: {why.rstrip('.')}. Nothing was played or recorded")


def wait_until(client, at, clock, sleep, every=KEEP_ALIVE_EVERY_S):
    """Sleep until clock() reaches `at`, pinging the server at least every `every` seconds so no
    wait outlasts the session's keep-alive."""
    while True:
        left = at - clock()
        if left <= 0:
            return
        sleep(min(left, every))
        if at - clock() > 0:
            client.keep_alive()


def clean_up(client, recording, out):
    """PANIC and stop the recording after an error, on a session of their own: the error may have
    been the session itself, as on 2026-12-10, when both went to the expired one and the recording
    ran on. Each step runs whether or not the one before it worked. A failure here is printed, never raised,
    so the error that stopped the piece is the one its caller sees."""
    try:
        fresh = client.fresh()
    except Exception as e:  # noqa: BLE001: any failure leaves the piece's own session to try
        out.write(f"cleanup: no new session ({e}); trying the piece's own\n")
        fresh = client
    steps_ = [("stop_trajectory_and_panic", {})]
    if recording:
        steps_.append(("record_session", {"action": "stop"}))
    try:
        for tool, args in steps_:
            try:
                fresh.call(tool, args)
                out.write(f"cleanup: {tool} done\n")
            except Exception as e:  # noqa: BLE001: printed; the next step still runs
                out.write(f"cleanup: {tool} FAILED: {e}\n")
    finally:
        if fresh is not client:
            fresh.close()


def perform(client, plan, clock=time.monotonic, sleep=time.sleep, out=sys.stdout):
    """Play the piece: each step at its time from the start, the session pinged through every
    wait. On any error, Ctrl-C included, PANIC and stop the recording on a new session, so the
    manifest still lands, then raise that error. Returns the drone job's final state."""
    preflight(client)
    check_midi_files(client, plan)
    t0 = clock()
    recording = False
    drone_job = None
    try:
        for t, movement, tool, args, _, what in plan:
            wait_until(client, t0 + t, clock, sleep)
            res = client.call(tool, args)
            if tool == "record_session":
                recording = args["action"] == "start"
            if tool == "hold_beating_drone":
                drone_job = res.get("job_id")
            out.write(f"{mmss(t):>6}  {movement:<3} {tool:<20} {what}\n")
            out.flush()
    except (Exception, KeyboardInterrupt) as e:
        out.write(f"stopped: {e}\n")
        clean_up(client, recording, out)
        raise
    if getattr(client, "reopened", 0):
        out.write(f"the server dropped the session {client.reopened} time(s); each request went again on a new one\n")
    if drone_job:
        job = client.call("get_job", {"job_id": drone_job})
        hold = ((job.get("result") or {}).get("content") or {}).get("hold")
        out.write(f"drone job {drone_job}: {job.get('state')}, hold {json.dumps(hold)}\n")
        return job
    return None


def main(argv=None):
    ap = argparse.ArgumentParser(description="Play Thirty-Six Strings on the PS-3300 FS inside record_session.")
    ap.add_argument("--dry-run", action="store_true", help="call only dry_run variants and print the plan")
    ap.add_argument("--name", default=None, help="record_session name (default thirty_six_strings_<UTC time>)")
    ap.add_argument("--smf", default=score.DEFAULT_SMF, help="the score's MIDI file (built if missing)")
    a = ap.parse_args(argv)
    smf = os.path.abspath(a.smf)
    if not os.path.exists(smf):
        with open(smf, "wb") as f:
            f.write(score.build_smf())
    name = a.name or time.strftime("thirty_six_strings_%Y%m%d_%H%M", time.gmtime())
    plan = steps(smf, name)
    client = connect()
    try:
        if a.dry_run:
            dry_run(client, plan)
        else:
            perform(client, plan)
    finally:
        client.close()


if __name__ == "__main__":
    main()
