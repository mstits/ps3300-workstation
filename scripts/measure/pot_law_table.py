"""Build the per-pot level tables the workstation plans with from a 10-bit TEMPERAMENT pot sweep.

    python3 -I scripts/measure/pot_law_table.py --panel LEFT --take TAKE.wav --schedule SCHEDULE.json \
        [--start-key 60] [--footage ft8] [--settle 0.15] [--window SECONDS] \
        [--out reference/calibration/pot_law.json] [--measured 2026-12-11]
    python3 -I scripts/measure/pot_law_table.py --panel LEFT READINGS.csv [READINGS.csv ...] [--out ...]
    python3 -I scripts/measure/pot_law_table.py --check reference/calibration/pot_law.json

Why levels: on 2026-12-10 every pot swept by 41h dump was a staircase, one level of about 0.9555
cents every 4.8 to 5 ten-bit values and flat between, and pots changed level at different values
(the evidence is in crates/ps3300-core/src/pot_law.rs). So a table lists, per pot, each level's run
of 10-bit values and its cents.

The take: one panel holds its 12 keys (--start-key and the 11 above, one per pitch class) while
its 12 pots step together by 41h dump through 10-bit 394 to 630, about -23 to +23 cents. The
schedule is a JSON list of [seconds from the take's onset, 10-bit value, ...], one per step, or an
object holding that list as "schedule", as p7's trajectory files do. Each step is read per key as
p7's seg.py reads it: a window --settle seconds after the step and --window long, decimated by 4,
Hann windowed and zero padded to 65536 points, the strongest peak within 45 cents of where the
key should sound, refined by a parabola through the log magnitudes. The onset is the first
millisecond above -45 dBFS.

Twelve keys a semitone apart leak into each other's peak unless the read is long. On synthetic
sines, Hann reads 0.25 s long were off by up to 0.9 cents at 4', and 0.5 s reads by 0.04; at 8',
0.5 s reads by 0.57 and 0.8 s by 0.12. So the read is at least 8 cycles of the lowest two keys' gap
in Hz (0.51 s from key 60 at 4', 1.03 s at 8'), the default, and each step must hold for the
settle plus the read: a 4' sweep of 237 values at 0.7 s a step runs under three minutes.

Readings files instead of a take: CSV with the header pot, ten_bit, cents (pot a pitch class name
C to B or 0 to 11; cents what the key sounded, with any fixed offset). One panel per run.

Per pot, in order:
1. Averages the readings at each 10-bit value.
2. Walks the values upward and starts a new level wherever one reads more than --jump cents
   (default 0.45, about half a level) from the mean of the level so far.
3. Pools a level that does not rise above the one below into it, weighted by values, and reports
   the count: a falling law has no single value for a pitch.
4. Splits values the sweep skipped between two levels at the midpoint, so the levels follow on.
5. Takes the pot's own offset out: the level holding 512 reads 0. A sweep that misses 512 is
   refused.
The panel's own levels, read by a pot the table does not list, are those of the measured pot whose
level changes agree best with the others'.

Output: format ps3300-pot-law/2, checked against the rules crates/ps3300-core/src/pot_law.rs checks
when the workstation builds. A table already at --out keeps its other panels, so three runs fill
one file. The workstation embeds reference/calibration/pot_law.json at build time and plans with
the shipped curve until it exists. Under a table the workstation refuses the tools that set pots by
7-bit CC, since the table is read at the values dumps set.
"""
import argparse
import csv
import json
import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

FORMAT = "ps3300-pot-law/2"
PANEL_NAMES = ["LEFT", "CENTER", "RIGHT"]
POT_NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"]
JUMP_CENTS = 0.45
BAND_CENTS = 45.0
FFT_POINTS = 1 << 16
DECIMATE = 4
ONSET_DB = -45.0
GAP_CYCLES = 8.0
WHAT = "levels of each TEMPERAMENT pot: [first, last, cents] per run of 10-bit values, the pot's offset out"


class TableError(Exception):
    pass


def mean(v):
    return sum(v) / len(v)


def cc_to_ten_bit(v):
    """The 10-bit value CC v sets on the synth, as codec::cc_to_ten_bit: bit replication,
    (v << 3) | (v >> 4), measured on the night of 2026-12-10 (FINE CC 12 at 96.25, CC 114 at 919.71)."""
    return (v << 3) | (v >> 4)


def cents_of(x):
    """Cents sent for a 10-bit value, as codec::ten_bit_to_bipolar reads it at +/-100: each CC
    step split evenly over the 10-bit values between two CCs, 0 cents on 516 (CC 64)."""
    x = min(max(x, 0), 1023)
    i = max(0, min(126, int(x) * 127 // 1023))
    while i > 0 and cc_to_ten_bit(i) > x:
        i -= 1
    while i < 126 and cc_to_ten_bit(i + 1) <= x:
        i += 1
    a, b = cc_to_ten_bit(i), cc_to_ten_bit(i + 1)
    c = i + (x - a) / (b - a)
    return (c - 64) / 63 * 100 if c >= 64 else (c - 64) / 64 * 100


def pot_index(name):
    s = str(name).strip()
    if s in POT_NAMES:
        return POT_NAMES.index(s)
    if s.isdigit() and 0 <= int(s) < 12:
        return int(s)
    raise TableError(f"pot {name!r} is not a pitch class name (C to B) or 0 to 11")


def read_csv(paths):
    """{pot index: {ten_bit: [cents, ...]}} from readings files."""
    pots = {}
    for path in paths:
        with open(path, newline="") as f:
            rows = csv.DictReader(f)
            header = [h.strip() for h in (rows.fieldnames or [])]
            rows.fieldnames = header
            missing = [c for c in ("pot", "ten_bit", "cents") if c not in header]
            if missing:
                raise TableError(f"{path}: no column {', '.join(missing)} in {header}")
            for row in rows:
                try:
                    x = float(row["ten_bit"])
                    y = float(row["cents"])
                except (TypeError, ValueError):
                    continue
                if not (math.isfinite(x) and math.isfinite(y)):
                    continue
                if x != int(x) or not 0 <= x <= 1023:
                    raise TableError(f"{path}: 10-bit value {row['ten_bit']!r} is not a whole number from 0 to 1023")
                pots.setdefault(pot_index(row["pot"]), {}).setdefault(int(x), []).append(y)
    if not pots:
        raise TableError("no readings in the files given")
    return pots


def read_schedule(path):
    """[(seconds from the onset, 10-bit value)] from a schedule file."""
    with open(path) as f:
        s = json.load(f)
    if isinstance(s, dict):
        s = s.get("schedule")
    if not isinstance(s, list) or not s:
        raise TableError(f"{path}: no schedule list")
    out = []
    for i, step in enumerate(s):
        ok = isinstance(step, list) and len(step) >= 2 and isinstance(step[0], (int, float)) and isinstance(step[1], int)
        if not ok or not 0 <= step[1] <= 1023:
            raise TableError(f"{path}: step {i} is not [seconds, 10-bit value 0 to 1023]")
        out.append((float(step[0]), step[1]))
    return out


def peak_hz(seg, sr, fc):
    """The strongest peak within BAND_CENTS of `fc`, refined by a parabola through log magnitudes."""
    import numpy as np
    spec = np.abs(np.fft.rfft(seg * np.hanning(len(seg)), FFT_POINTS))
    df = sr / FFT_POINTS
    lo = int(fc * 2 ** (-BAND_CENTS / 1200) / df)
    hi = int(fc * 2 ** (BAND_CENTS / 1200) / df) + 1
    i = lo + int(np.argmax(spec[lo:hi]))
    a, b, c = np.log(spec[i - 1:i + 2] + 1e-300)
    den = a - 2 * b + c
    return (i + (0.5 * (a - c) / den if den != 0 else 0.0)) * df


def shortest_window(start_key=60, footage="ft8"):
    """The shortest read that parts the lowest two keys held: GAP_CYCLES of their gap in Hz."""
    from spike_common import key_hz
    return GAP_CYCLES / (key_hz(start_key, footage) * (2 ** (1 / 12) - 1))


def read_take(wav, schedule, start_key=60, footage="ft8", settle=0.15, window=None):
    """{pot index: {ten_bit: [cents, ...]}}: each step of the schedule read on every key, cents
    from the key's equal-tempered pitch at the footage. `window` None reads for
    [`shortest_window`]; a shorter one is refused, as is a schedule whose steps do not hold for
    `settle` plus the window."""
    import numpy as np
    from spike_common import key_hz, read_wav
    need = shortest_window(start_key, footage)
    window = need if window is None else window
    if window < need - 1e-9:
        raise TableError(
            f"a {window} s read cannot part keys a semitone apart at {footage} from key {start_key}: neighbours leak "
            f"into each other's peak by tenths of a cent. Read at least {need:.2f} s, or hold the keys at a higher footage"
        )
    times = [t for t, _ in schedule]
    held = min((b - a for a, b in zip(times, times[1:])), default=math.inf)
    if held < settle + window - 1e-9:
        raise TableError(f"the schedule's steps hold {held:.3f} s, under the {settle} s settle and {window:.2f} s read")
    x, sr = read_wav(wav)
    hop = sr // 1000
    env = np.sqrt((x[: len(x) // hop * hop] ** 2).reshape(-1, hop).mean(1))
    loud = np.nonzero(20 * np.log10(env + 1e-12) > ONSET_DB)[0]
    if not len(loud):
        raise TableError(f"{wav}: nothing above {ONSET_DB} dBFS")
    onset, end = loud[0] * hop / sr, (loud[-1] + 1) * hop / sr
    xd = x[: len(x) // DECIMATE * DECIMATE].reshape(-1, DECIMATE).mean(1)
    srd = sr / DECIMATE
    pots = {}
    for t, v in schedule:
        a = onset + t + settle
        if a + window > end:
            break
        seg = xd[int(a * srd): int((a + window) * srd)]
        for k in range(12):
            key = start_key + (k - start_key) % 12
            et = key_hz(key, footage)
            f = peak_hz(seg, srd, et * 2 ** (cents_of(v) / 1200))
            pots.setdefault(k, {}).setdefault(v, []).append(1200 * math.log2(f / et))
    if not pots:
        raise TableError(f"{wav}: no step of the schedule fits in the take")
    return pots


def levels_of(readings, jump=JUMP_CENTS):
    """One pot's levels, [[first, last, cents]] with the level holding 512 at 0, and how many
    levels were pooled because they did not rise."""
    runs = []  # [first, last, sum of cents, values]
    for x in sorted(readings):
        y = mean(readings[x])
        if runs and abs(y - runs[-1][2] / runs[-1][3]) <= jump:
            runs[-1][1] = x
            runs[-1][2] += y
            runs[-1][3] += 1
        else:
            runs.append([x, x, y, 1])
    blocks, pooled = [], 0
    for r in runs:
        blocks.append(r)
        while len(blocks) > 1 and blocks[-1][2] / blocks[-1][3] <= blocks[-2][2] / blocks[-2][3]:
            top = blocks.pop()
            blocks[-1][1] = top[1]
            blocks[-1][2] += top[2]
            blocks[-1][3] += top[3]
            pooled += 1
    out = [[first, last, s / n] for first, last, s, n in blocks]
    for below, above in zip(out, out[1:]):
        if above[0] > below[1] + 1:
            cut = (below[1] + above[0]) // 2
            below[1], above[0] = cut, cut + 1
    holding = [lv for lv in out if lv[0] <= 512 <= lv[1]]
    if not holding:
        raise TableError(f"the sweep runs {out[0][0]} to {out[-1][1]} and does not hold 512, so the pot's offset cannot be taken out")
    zero = holding[0][2]
    return [[a, b, 0.0 if a <= 512 <= b else round(c - zero, 3)] for a, b, c in out], pooled


def changes(levels):
    """The 10-bit values where a pot moves to a new level."""
    return {lv[0] for lv in levels[1:]}


def most_shared(levels_by_pot):
    """The pot whose level changes differ least, summed over the others, from the other pots'."""
    def apart(k):
        return sum(len(changes(levels_by_pot[k]) ^ changes(levels_by_pot[j])) for j in levels_by_pot if j != k)
    return min(sorted(levels_by_pot), key=apart)


def check_levels(runs, whose):
    """The rules pot_law.rs `Levels::new` checks, the first broken one raised."""
    if not isinstance(runs, list):
        raise TableError(f"{whose}: levels must be a list")
    for i, r in enumerate(runs):
        whole = isinstance(r, list) and len(r) == 3 and all(isinstance(v, int) and not isinstance(v, bool) and 0 <= v <= 65535 for v in r[:2])
        if not (whole and isinstance(r[2], (int, float)) and not isinstance(r[2], bool)):
            raise TableError(f"{whose}: level {i} is not [first, last, cents] with whole 10-bit values")
    if len(runs) < 2:
        raise TableError(f"{whose}: {len(runs)} levels, at least 2 are needed")
    for i, (first, last, cents) in enumerate(runs):
        if last > 1023:
            raise TableError(f"{whose}: level {i} runs to 10-bit value {last}, past 1023")
        if first > last:
            raise TableError(f"{whose}: level {i} starts at {first}, after its last value {last}")
        if not math.isfinite(cents):
            raise TableError(f"{whose}: level {i} has no finite cents")
        if first <= 512 <= last and cents != 0:
            raise TableError(f"{whose}: level {i} holds 512 and reads {cents}, not 0: take the pot's offset out")
    for i in range(1, len(runs)):
        if runs[i][0] != runs[i - 1][1] + 1:
            raise TableError(f"{whose}: levels must follow on, level {i} starts at {runs[i][0]} after one that ends at {runs[i - 1][1]}")
        if runs[i][2] <= runs[i - 1][2]:
            raise TableError(f"{whose}: cents must rise, level {i} ({runs[i][2]}) follows {runs[i - 1][2]}")


def check(table):
    """The rules crates/ps3300-core/src/pot_law.rs checks, the first broken one raised."""
    if not isinstance(table, dict):
        raise TableError("the table is not an object")
    if table.get("format") != FORMAT:
        raise TableError(f"format {table.get('format')!r}, expected {FORMAT!r}")
    extra = set(table) - {"format", "what", "source", "panels"}
    if extra:
        raise TableError(f"unknown fields {sorted(extra)}")
    if not isinstance(table.get("what", ""), str):
        raise TableError("what must be text")
    panels = table.get("panels")
    if not isinstance(panels, dict) or not panels:
        raise TableError("no panels")
    for name, p in panels.items():
        if name not in PANEL_NAMES:
            raise TableError(f"panel {name!r} is not one of {PANEL_NAMES}")
        if not isinstance(p, dict):
            raise TableError(f"{name}: not an object")
        extra = set(p) - {"levels", "pots"}
        if extra:
            raise TableError(f"{name}: unknown fields {sorted(extra)}")
        check_levels(p.get("levels"), name)
        pots = p.get("pots", {})
        if not isinstance(pots, dict):
            raise TableError(f"{name}: pots must be an object")
        for pot, own in pots.items():
            if pot not in POT_NAMES:
                raise TableError(f"{name}: pot {pot!r} is not one of {POT_NAMES}")
            if not isinstance(own, dict) or set(own) != {"levels"}:
                raise TableError(f"{name} {pot}: a pot holds levels and nothing else")
            check_levels(own["levels"], f"{name} {pot}")
    return table


def build(pots, panel, measured=None, files=(), jump=JUMP_CENTS, existing=None):
    """The table with `panel` built from `pots` ({pot index: {ten_bit: [cents]}}) and the other
    panels of `existing` kept, and a list of notes for the person running it."""
    if panel not in PANEL_NAMES:
        raise TableError(f"panel {panel!r} is not one of {PANEL_NAMES}")
    levels, pooled, notes = {}, {}, []
    for k in sorted(pots):
        try:
            levels[k], pooled[k] = levels_of(pots[k], jump)
        except TableError as e:
            raise TableError(f"{panel} {POT_NAMES[k]}: {e}") from None
        if pooled[k]:
            notes.append(f"{POT_NAMES[k]}: {pooled[k]} levels that did not rise were pooled with the one below")
    shared = most_shared(levels)
    steps = [b[2] - a[2] for lv in levels.values() for a, b in zip(lv, lv[1:])]
    runs = [b - a + 1 for lv in levels.values() for a, b, _ in lv[1:-1]]
    table = json.loads(json.dumps(existing)) if existing else {}
    table["format"] = FORMAT
    table["what"] = WHAT
    if not isinstance(table.get("source"), dict):
        table["source"] = {}
    table["source"]["script"] = "scripts/measure/pot_law_table.py"
    table["source"].setdefault("panels", {})[panel] = {
        "measured": measured,
        "files": list(files),
        "pots": [POT_NAMES[k] for k in sorted(levels)],
        "readings": sum(len(v) for xs in pots.values() for v in xs.values()),
        "levels_per_pot": {POT_NAMES[k]: len(lv) for k, lv in sorted(levels.items())},
        "mean_level_cents": round(mean(steps), 4) if steps else None,
        "mean_run_values": round(mean(runs), 3) if runs else None,
        "panel_levels_from": POT_NAMES[shared],
        "pooled_not_rising": sum(pooled.values()),
        "jump_cents": jump,
    }
    table.setdefault("panels", {})[panel] = {
        "levels": levels[shared],
        "pots": {POT_NAMES[k]: {"levels": lv} for k, lv in sorted(levels.items())},
    }
    return check(table), notes


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("csv", nargs="*", help="readings CSV files, instead of --take")
    ap.add_argument("--panel", choices=PANEL_NAMES, help="the panel swept")
    ap.add_argument("--take", help="the sweep's WAV")
    ap.add_argument("--schedule", help="the sweep's steps, JSON")
    ap.add_argument("--start-key", type=int, default=60, help="the lowest key held; the 11 above it are held too")
    ap.add_argument("--footage", default="ft8", choices=["ft16", "ft8", "ft4", "ft2"], help="the panel's footage")
    ap.add_argument("--settle", type=float, default=0.15, help="seconds from a step to its window")
    ap.add_argument("--window", type=float, help="seconds read per step; default and least, 8 cycles of the lowest keys' gap")
    ap.add_argument("--jump", type=float, default=JUMP_CENTS, help="cents from a level's mean that start a new one")
    ap.add_argument("--out", default=os.path.join("reference", "calibration", "pot_law.json"))
    ap.add_argument("--measured", help="when the sweep ran, e.g. 2026-12-11")
    ap.add_argument("--check", metavar="TABLE", help="check a table file and write nothing")
    a = ap.parse_args(argv)
    try:
        if a.check:
            with open(a.check) as f:
                t = check(json.load(f))
            for name, p in t["panels"].items():
                lv = p["levels"]
                print(f"{a.check} {name}: {len(lv)} levels, 10-bit {lv[0][0]} to {lv[-1][1]}, {len(p.get('pots', {}))} pots of their own")
            return 0
        if not a.panel:
            ap.error("--panel is needed to build a table")
        if a.take or a.schedule:
            if not (a.take and a.schedule) or a.csv:
                ap.error("give --take with --schedule, or readings files, not both")
            pots = read_take(a.take, read_schedule(a.schedule), a.start_key, a.footage, a.settle, a.window)
            files = [a.take, a.schedule]
        elif a.csv:
            pots, files = read_csv(a.csv), a.csv
        else:
            ap.error("give --take and --schedule, readings files, or --check TABLE")
        existing = None
        if os.path.exists(a.out):
            with open(a.out) as f:
                existing = check(json.load(f))
        table, notes = build(pots, a.panel, a.measured, [os.path.basename(p) for p in files], a.jump, existing)
    except (TableError, OSError, ValueError) as e:
        print(f"pot_law_table: {e}", file=sys.stderr)
        return 1
    with open(a.out, "w") as f:
        json.dump(table, f, indent=1)
        f.write("\n")
    s = table["source"]["panels"][a.panel]
    print(f"wrote {a.out} {a.panel}: {s['readings']} readings on {len(s['pots'])} pots, "
          f"{s['mean_level_cents']} cents a level, {s['mean_run_values']} values a run")
    for name, n in s["levels_per_pot"].items():
        print(f"  {name}: {n} levels")
    print(f"  the panel's own levels are {s['panel_levels_from']}'s")
    for n in notes:
        print(f"  note: {n}")
    print("Rebuild the workstation to plan with it (build.rs embeds the file).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
