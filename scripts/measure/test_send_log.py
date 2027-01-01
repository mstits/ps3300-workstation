"""Offline tests for send_log.py: a small MIDI file and a made-up send log in, the table out. No synth.

    python3 -I scripts/measure/test_send_log.py
"""
import collections
import contextlib
import io
import json
import math
import os
import random
import re
import sys
import tempfile
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import send_log as sl  # noqa: E402

ROOT = os.path.normpath(os.path.join(HERE, "..", ".."))
FINE = 34


def vlq(n):
    out = [n & 0x7F]
    while n := n >> 7:
        out.append(n & 0x7F | 0x80)
    return bytes(reversed(out))


def track(events):
    """(tick, bytes) in order as an MTrk chunk."""
    body, was = b"", 0
    for tick, b in events:
        body += vlq(tick - was) + b
        was = tick
    body += b"\x00\xff\x2f\x00"
    return b"MTrk" + len(body).to_bytes(4, "big") + body


def smf(tracks, division=500):
    """500 ticks a quarter at the default 120 BPM is a tick a millisecond."""
    head = b"MThd" + b"".join(n.to_bytes(k, "big") for n, k in ((6, 4), (1, 2), (len(tracks), 2), (division, 2)))
    return head + b"".join(track(t) for t in tracks)


def toggles(start, every, n, cc=FINE, channel=0, value=102):
    """n moves between 102 and 64."""
    return [(start + k * every, bytes([0xB0 | channel, cc, value if k % 2 == 0 else 64])) for k in range(n)]


MESSAGE_COLUMNS = ["number", "at_ms", "since_start_ms", "took_ms", "kind", "bytes", "length", "outcome"]
WAKE_COLUMNS = ["at_ms", "since_start_ms", "late_ms", "last_due_ms", "grid_tick", "controls", "ccs", "replaced", "cancelled",
                "staged_replaced", "staged_cancelled", "staged_dropped", "staged_untimed"]


def wake(at, first, last, controls, ccs=None, grid=False, **counts):
    """The row of a wake that began `at` ms after the start and took `controls` steps, due from
    `first` to `last`."""
    row = {"at_ms": round(1000 + at, 3), "since_start_ms": at, "late_ms": round(at - first, 3), "last_due_ms": last, "grid_tick": grid,
           "controls": controls, "ccs": controls if ccs is None else ccs}
    return [{**row, **counts}.get(c, 0) for c in WAKE_COLUMNS]


def log(messages, wakes, **over):
    """A log file holding messages as (ms since the start, bytes, outcome), a 41h dump with None for
    its bytes, and `wakes` as `wake` makes them."""
    out = {
        "format": sl.FORMAT,
        "window": {"from_ms": 900.0, "to_ms": 9000.0},
        "playback": {"kind": "midi_file", "name": "toggles", "started_ms": 1000.0, "started_unix_ms": 0, "length_ms": 500.0},
        "pot_law": "table",
        "global_channel": 1,
        "multi_channel": True,
        "messages_lost": {"entries": 0, "exact": True},
        "wakes_lost": {"entries": 0, "exact": True},
        "message_columns": MESSAGE_COLUMNS,
        "messages": [
            [i, round(1000 + at, 3), at, 0.02, "cc" if b else "sysex_41h", b.hex(" ").upper() if b else None, len(b) if b else 716, o]
            for i, (at, b, o) in enumerate(messages)
        ],
        "wake_columns": WAKE_COLUMNS,
        "wakes": wakes,
    }
    return {**out, **over}


HELD = (0, bytes([0xB0, FINE, 64]))
VOLUME = (0, bytes([0xB0, 22, 64]))


def played(moves, merged=(), late=0.25):
    """The messages and wakes of a playback that sends each move `late` ms after its time, except
    the pairs starting at the indices in `merged`, which one wake serves and cancels."""
    messages, wakes, k = [], [wake(0.1, 0, 0, 1)], 0
    while k < len(moves):
        first, at = moves[k][0], moves[k][0] + late
        if k in merged:
            last = moves[k + 1][0]
            wakes.append(wake(last + late, first, last, 2, replaced=1, cancelled=1))
            k += 2
            continue
        messages.append((at, moves[k][1], "accepted"))
        wakes.append(wake(at, first, first, 1))
        k += 1
    return messages, wakes


def table(messages, wakes, *lanes, **over):
    """The rows for a log beside a file that holds `lanes`, a track each."""
    return sl.compare(log(messages, wakes, **over), sl.smf_ccs(smf(lanes)))[0]


def counts(row):
    """What the row counts, zeros left out."""
    return {k: row[k] for k in (*sl.FATES, "extra") if row[k]}


class MadeUpWorker:
    """A worker of the test's own, small enough to know what became of every move. `step`, `stage`,
    `hold`, `requeue` and `dump` are OutputScheduler's (crates/ps3300-midi/src/scheduler.rs) branch
    for branch, on its state: `sent` is last_sent, `queue` is dirty and `moved` is moved. Each waiting
    value also names the change that set it, so a count is written down against that change.

    `odds` turns its troubles on: "late" wakes, a "ceiling" on the mixer, send steps "blocked" for a
    while, a "tight" budget, a control "held" for dumps, a port that "refuses" and stays closed, a
    "hand" that sets controls after the last step, a "preset" whose values still wait in the queue
    when the file starts. The ceiling moves with the peak lanes of PEAKS, as SafetyLimiter::enforce
    moves it. A reconnect is not among them: the script refuses such a log."""

    def __init__(self, rng, lanes, odds, outcome="accepted"):
        self.rng, self.lanes, self.odds, self.outcome = rng, lanes, odds, outcome
        self.synth = {n: rng.choice([evs[0][1], 50]) for n, evs in lanes.items()}
        self.live = self.synth
        self.clamp()
        self.live, self.sent = dict(self.synth), dict(self.synth)
        # By control: [value, whether a timed step's, its change] in the queue, and [value before,
        # last value, its change] of the moves no send step has taken.
        self.queue, self.moved, self.newest, self.held = {}, {}, {}, set()
        if "preset" in odds:
            for n in sorted(lanes):
                self.live[n] = rng.choice([self.live[n], lanes[n][0][1], *(v for _, v in lanes[n][1:4])])
            self.clamp()
            self.queue = {n: [v, False, None] for n, v in self.live.items() if v != self.synth[n]}
        # The change whose value the synth does not have yet, by control. What leaves with none owed
        # was the saver's doing or a hand's.
        self.owed = {}
        # What became of each change, the first value included, and when its message left.
        self.fate = {n: ["not_in_log"] * len(evs) for n, evs in lanes.items()}
        self.hand = {n: {} for n in lanes}
        self.extra = dict.fromkeys(lanes, 0)
        self.messages, self.wakes = [], []
        self.port_open = True

    def clamp(self):
        """The speaker saver on CH1 VOLUME. CENTER is hot throughout, LEFT unless its peak lane says
        otherwise, RIGHT only when its peak lane does."""
        if "ceiling" in self.odds and VOLUME_1 in self.live and self.live.get(PEAKS[0], 127) >= 96:
            cap = 88 if self.live.get(PEAKS[1], 0) >= 96 else 100
            self.live[VOLUME_1] = min(self.live[VOLUME_1], cap)

    def by_hand(self, now):
        """A preset loaded or a knob turned after the last step. It takes no value that could pass for
        one of the file's still waiting: no log can tell those apart."""
        for n in sorted(self.lanes):
            if n == POT or self.hand_rng.random() < 0.4:
                continue
            last, wanted = self.lanes[n][-1]
            values = [30, 50, 80] + [64, 88, 100, 102, 120] * (now - last > 80)
            value = self.hand_rng.choice([v for v in values if v not in (wanted, self.synth[n])])
            self.live[n] = value
            self.owed.pop(n, None)
        self.clamp()

    def run(self):
        rng, last = self.rng, max(evs[-1][0] for evs in self.lanes.values())
        self.steps = sorted((t, i, n) for n, evs in self.lanes.items() for i, (t, _) in enumerate(evs))
        self.blocked, self.holds = self.spans("blocked", last, 25), self.spans("held", last, 60)
        self.held_lane = rng.choice(sorted(self.lanes))
        self.hand_rng = random.Random(f"hand {last} {len(self.steps)}")
        hands = sorted(last + self.hand_rng.uniform(1, 250) for _ in range(self.hand_rng.randint(1, 2))) if "hand" in self.odds else []
        now, grid = 0.0, rng.uniform(0, 10)
        while grid < last + 300:
            due = self.steps[0][0] if self.steps else math.inf
            late = rng.uniform(2, 6) if "late" in self.odds and rng.random() < 0.4 else rng.uniform(0.01, 0.3)
            done = self.messages[-1][0] if self.messages else 0
            now = round(max(now, done, min(grid, due) + late) + 0.01, 3)
            self.c = collections.Counter()
            if hands and hands[0] <= now and not self.steps:
                hands.pop(0)
                self.by_hand(now)
            # A wake once the grid's next place has come is a grid tick. It serves the latest place
            # reached, so what fell due between that place and the tick is left to the next wake
            # (`grid_place` in crates/ps3300-midi/src/engine.rs).
            on_grid = grid <= now
            if on_grid:
                grid += (now - grid) // 10 * 10
            self.wake(now, grid if on_grid else now, on_grid)
            if on_grid:
                grid += 10
        self.ends = now
        return self

    def spans(self, odd, last, longest):
        if odd not in self.odds:
            return []
        starts = [self.rng.uniform(0, last) for _ in range(self.rng.randint(1, 4))]
        return [(s, s + self.rng.uniform(3, longest)) for s in starts]

    def wake(self, now, upto, on_grid):
        took, moved = [], set()
        while self.steps and self.steps[0][0] <= upto:
            # The control changes of one ms go in together, and the saver judges the patch after them.
            t, was, set_now = self.steps[0][0], dict(self.live), set()
            while self.steps and self.steps[0][0] == t:
                _, i, n = self.steps.pop(0)
                took.append(t)
                set_now.add(n)
                self.live[n], self.newest[n], self.fate[n][i] = self.lanes[n][i][1], i, "no_message"
            self.clamp()
            moved |= set_now
            for n in sorted(self.lanes):
                waits = self.moved.get(n) or self.queue.get(n)
                if self.live[n] != was[n]:
                    # A volume the saver turns down is still the change's that waits, at another value.
                    self.step(n, was[n], self.live[n], self.newest[n] if n in set_now else waits and waits[2])
        for n in self.lanes:
            # A CC can still leave for a value the synth has: a dump has carried the change that waits.
            waits = self.queue.get(n)
            leaves = waits and waits[0] == self.live[n] and waits[2] is not None or n in self.moved and self.sent[n] != self.live[n]
            if self.live[n] == self.synth[n] and not leaves:
                self.owed.pop(n, None)
            elif n in moved:
                self.owed[n] = self.newest[n]
        if not any(a <= now < b for a, b in self.blocked):
            self.send(now, on_grid)
        if took or sum(self.c.values()):
            first, last = (took[0], took[-1]) if took else (now, None)
            self.wakes.append(wake(now, first, last, len(set(took)), ccs=len(took), grid=on_grid, **self.c))

    def merge(self, n, change, by=None):
        """A count has just been made of `change`, for the change `by`."""
        if change not in (None, by) and change not in self.hand[n]:
            self.fate[n][change] = "merged"

    def step(self, n, before, value, change):
        if (m := self.moved.get(n)) is None:
            self.moved[n] = [before, value, change]
            return
        self.c["replaced"] += 1
        self.merge(n, m[2], change)
        if m[0] == value:
            self.c["cancelled"] += 1
            self.merge(n, change)
            del self.moved[n]
        else:
            m[1:] = value, change

    def stage(self, n):
        value, timed, change = self.live[n], False, None
        if m := self.moved.get(n):
            if m[1] != value:
                self.c["replaced"] += 1
                self.merge(n, m[2])
                del self.moved[n]
            elif n not in self.held:
                timed, change = True, m[2]
                del self.moved[n]
        if n in self.held:
            return
        already, waits = self.sent[n] == value, self.queue.get(n)
        if waits and waits[0] == value:
            if waits[1] and timed:
                self.c["staged_replaced"] += 1
                self.merge(n, waits[2], change)
            self.queue[n] = [value, waits[1] or timed, change if timed else waits[2]]
        elif already:
            self.queue.pop(n, None)
            if waits and waits[1]:
                self.c["staged_cancelled" if timed else "staged_replaced"] += 1
                self.merge(n, waits[2])
            else:
                # What waited was no move; the one that puts the control back is, and counts by itself.
                self.c["staged_untimed"] += waits is not None
                self.c["cancelled"] += timed
            if timed:
                self.merge(n, change)
        else:
            if waits:
                self.c["staged_replaced" if waits[1] else "staged_untimed"] += 1
                if waits[1]:
                    self.merge(n, waits[2], change)
            self.queue[n] = [value, timed, change]

    def requeue(self, n):
        value, _, change = self.queue.pop(n)
        before = self.sent[n]
        if later := self.moved.pop(n, None):
            self.c["replaced"] += 1
            self.merge(n, change, later[2])
            _, value, change = later
        if before == value:
            self.c["cancelled"] += 1
            self.merge(n, change)
        else:
            self.moved[n] = [before, value, change]

    def hold(self, n):
        self.held.add(n)
        if n in self.queue and self.queue[n][1]:
            self.requeue(n)
        elif self.queue.pop(n, None):
            self.c["staged_untimed"] += 1

    def dump(self, at):
        """A 41h dump of the live patch leaves: every control's value, those in the queue too, which
        still leave as CCs in their turn."""
        self.messages.append((at, None, self.outcome if self.port_open else "no_port"))
        for n, value in self.live.items():
            if n in self.moved and self.moved[n][1] == value:
                del self.moved[n]
            if n in self.queue and self.queue[n][0] == value:
                self.queue[n][1], self.sent[n] = False, value
            elif n in self.held:
                self.sent[n] = value
            if n not in self.queue:
                self.owed.pop(n, None)
            self.synth[n] = value

    def send(self, now, on_grid):
        at, self.held = now, set()
        for n in sorted(self.lanes):
            if n == POT or n == self.held_lane and any(a <= now < b for a, b in self.holds):
                self.hold(n)
        for n in sorted(self.lanes):
            self.stage(n)
        for n in sorted(self.queue, key=lambda _: self.rng.random()):
            if "tight" in self.odds and self.rng.random() < 0.4:
                continue
            at = round(at + 0.02, 3)
            value, _, waited = self.queue.pop(n)
            self.leave(n, value, waited, at)
        if on_grid and any(self.live[n] != self.synth[n] for n in self.held):
            self.dump(round(at + 0.02, 3))

    def leave(self, n, value, waited, at):
        outcome = self.outcome if self.port_open else "no_port"
        if "refuses" in self.odds and self.port_open and self.rng.random() < 0.05:
            outcome, self.port_open = "refused", False
        cc = bytes([{"LEFT": 0xB0, "CENTER": 0xB1, "RIGHT": 0xB2, "mixer": 0xB4}[n[0]], n[1], value])
        self.messages.append((at, cc, outcome))
        i = self.newest.get(n)
        if waited not in (i, None) and waited not in self.hand[n] and self.fate[n][i] == "merged":
            # The newest was put back at the value that waited: one message for the two of them, and
            # it is the newest one's.
            self.fate[n][waited], self.fate[n][i] = "merged", "no_message"
        # What leaves after the first value alone is the first value's: a log does not say whether
        # the synth had it.
        if i in self.hand[n] or i and self.owed.get(n) != i:
            self.extra[n] += 1
        elif i is not None:
            self.hand[n][i] = at
            same = value == self.lanes[n][i][1]
            self.fate[n][i] = {"accepted": "sent" if same else "sent_other", "demo": "demo"}.get(outcome, "refused")
        self.sent[n] = self.synth[n] = value
        if self.live[n] == value:
            self.owed.pop(n, None)

    def log(self, keep_messages=None, keep_wakes=None, **over):
        """Its log, with only the newest so many messages and wakes when a number is given."""
        gone = 0 if keep_messages is None else max(0, len(self.messages) - keep_messages)
        gone_wakes = 0 if keep_wakes is None else max(0, len(self.wakes) - keep_wakes)
        out = log(self.messages, self.wakes, window={"from_ms": 1000.0, "to_ms": 1000 + self.ends}, global_channel=5,
                  messages_lost={"entries": gone, "exact": True}, wakes_lost={"entries": gone_wakes, "exact": True}, **over)
        out["messages"], out["wakes"] = out["messages"][gone:], out["wakes"][gone_wakes:]
        return out

    def file(self):
        tracks = []
        for (row, cc), evs in self.lanes.items():
            tracks.append([(t, bytes([{"CENTER": 0xB1, "RIGHT": 0xB2}.get(row, 0xB0), cc, v])) for t, v in evs])
        return sl.smf_ccs(smf(tracks))


POT, VOLUME_1 = ("LEFT", 57), ("mixer", 22)
LANES = (("LEFT", FINE), VOLUME_1, ("CENTER", FINE), POT)
# DLPF PEAK of the panels whose heat moves the made-up worker's ceiling.
PEAKS = (("LEFT", 40), ("RIGHT", 40))
TROUBLES = ("late", "ceiling", "blocked", "tight", "held", "refuses")


def random_lanes(rng, names):
    """Per control toggles, 120 and 110 in turn (both over the ceiling) or any steps, in blocks 1 to
    12 ms apart."""
    out = {}
    for n in names:
        kind, t = rng.choice(["toggle", "toggle", "over", "any"]), rng.randint(20, 40)
        evs = [(0, 64)]
        for _ in range(rng.randint(1, 3)):
            every = rng.choice([1, 2, 2, 3, 5, 10, 12])
            for _ in range(rng.randint(5, 40)):
                was = evs[-1][1]
                step = rng.choice([v for v in (40, 64, 100, 110, 120) if v != was])
                v = {"toggle": 64 if was != 64 else 120, "over": 110 if was == 120 else 120, "any": step}[kind]
                evs.append((t, v))
                t += every
            t += rng.randint(0, 60)
        out[n] = evs
    return out


def some_worlds(n):
    """(seed, controls, troubles) of `n` made-up worlds."""
    for seed in range(n):
        rng = random.Random(f"world {seed}")
        yield seed, LANES[:rng.randint(1, 4)], [t for t in TROUBLES if rng.random() < 0.4]


def saver_worlds(n):
    """`n` more, each with a volume under a ceiling that peak lanes move, a hand after the last step, or
    both."""
    for seed in range(n):
        rng = random.Random(f"saver {seed}")
        kind = rng.choice(["peaks", "hand", "both"])
        names = LANES[:rng.randint(2, 3)]
        if kind != "hand":
            names += tuple(p for p in PEAKS if rng.random() < 0.7)
        odds = [t for t in TROUBLES if t != "ceiling" and rng.random() < 0.25]
        yield seed, names, ["ceiling", *odds, *["hand"] * (kind != "peaks")]


def preset_worlds(n):
    """`n` more, each with a preset's values still in the queue when the file starts: a pair of values
    of which the first is no timed step's and the second is."""
    for seed in range(n):
        rng = random.Random(f"preset {seed}")
        yield seed, LANES[:rng.randint(1, 4)], ["preset", *(t for t in TROUBLES if rng.random() < (0.6 if t in ("tight", "blocked") else 0.2))]


class SendLog(unittest.TestCase):
    def test_a_merged_pair_shows_in_its_block_only(self):
        """Two blocks, 10 ms and 2 ms apart; one pair of the second merges in a late wake. Seen
        failing with the wakes' counts not read: "(2, 24, 22, 0)" for "(2, 24, 22, 2)"."""
        slow, fast = toggles(100, 10, 10), toggles(300, 2, 24)
        ccs = sl.smf_ccs(smf([[HELD, *slow, *fast]]))
        rows, _ = sl.compare(log(*played(slow + fast, merged={16})), ccs)
        self.assertEqual([(r["every_ms"], r["planned"], r["sent"], r["merged"]) for r in rows], [(10, 10, 10, 0), (2, 24, 22, 2)])
        self.assertEqual([(r["worker_steps"], r["worker_merged"]) for r in rows], [(10, 0), (24, 2)])
        self.assertEqual([r["late_ms"] for r in rows], [[0.25] * 3] * 2)
        self.assertEqual([r["extra"] for r in rows], [0, 0])

    def test_blocks_lie_by_the_playback_s_start_and_not_by_the_first_message(self):
        """The first pair never left, so the first message is the third move's. Seen failing with
        the first message laid on the first move: "[[5.0, 5.0, 5.0]] != [[0.25, 0.25, 0.25]]"."""
        lane = toggles(100, 5, 20)
        rows = table(*played(lane, merged={0}), [HELD, *lane])
        self.assertEqual([r["late_ms"] for r in rows], [[0.25] * 3])
        self.assertEqual([(r["planned"], r["sent"], r["merged"]) for r in rows], [(20, 18, 2)])

    def test_a_refused_message_is_neither_sent_nor_merged(self):
        """One message the port refused and one with no port open. Seen failing with the outcome not
        read: "{'sent': 6} != {'sent': 4, 'refused': 2}"."""
        lane = toggles(100, 5, 6)
        messages, wakes = played(lane)
        messages[2] = (*messages[2][:2], "refused")
        messages[3] = (*messages[3][:2], "no_port")
        (row,) = table(messages, wakes, [HELD, *lane])
        self.assertEqual(counts(row), {"sent": 4, "refused": 2})

    def test_moves_the_log_does_not_cover_are_not_called_merged(self):
        """A log overwritten up to the fifth move, and a playback stopped after the tenth. What the
        synth held before the fifth is gone too, so its message could be a knob's.
        Seen failing with no message taken as lost: "{'sent': 6, 'cannot_tell': 4, 'not_in_log': 10}"."""
        lane = toggles(100, 5, 20)
        messages, wakes = played(lane)
        cut = log(messages[4:10], wakes[:11], messages_lost={"entries": 4, "exact": True})
        (row,), lost = sl.compare(cut, sl.smf_ccs(smf([[HELD, *lane]])))
        self.assertEqual(counts(row), {"sent": 5, "cannot_tell": 1, "not_in_log": 14})
        self.assertIn("14 moves not in the log", sl.report([row], lost))
        self.assertIn("the log lost 4 messages before it was read", sl.report([row], lost))

    def test_a_late_message_goes_to_the_newest_move_its_wake_took(self):
        """One wake takes three toggles and sends the third. Seen failing with the message given to
        the oldest the wake took: "{'sent': 7, 'merged': 1, 'no_message': 1} != {'sent': 7, 'merged':
        2}"."""
        lane = toggles(100, 2, 9)
        messages = [(t + 0.5, b, "accepted") for t, b in lane[2:]]
        wakes = [wake(0.1, 0, 0, 1), wake(104.4, 100, 104, 3, replaced=1, cancelled=1)] + [wake(t + 0.4, t, t, 1) for t, _ in lane[3:]]
        (row,) = table(messages, wakes, [HELD, *lane])
        self.assertEqual(counts(row), {"sent": 7, "merged": 2})
        self.assertEqual(row["late_ms"][2], 0.5)

    def test_a_late_grid_tick_s_message_belongs_to_the_move_it_took(self):
        """The tick due at 110 ms acts at 114.05, after the moves at 112 and 114 were due too, and
        takes only the move at 110; the next wake takes those two, which put the value back.
        Seen failing with a wake taken to serve all that was due when it began: "{'sent': 8,
        'cannot_tell': 4} != {'sent': 10, 'merged': 2}"."""
        lane = toggles(100, 2, 12)
        messages = [(t + 0.1, b, "accepted") for t, b in lane if t not in (110, 112, 114)] + [(114.1, lane[5][1], "accepted")]
        wakes = [wake(0.1, 0, 0, 1)] + [wake(t + 0.05, t, t, 1) for t, _ in lane if t not in (110, 112, 114)]
        wakes += [wake(114.05, 110, 110, 1, grid=True), wake(114.15, 112, 114, 2, replaced=1, cancelled=1)]
        (row,) = table(sorted(messages), sorted(wakes), [HELD, *lane])
        self.assertEqual(counts(row), {"sent": 10, "merged": 2})
        self.assertAlmostEqual(row["late_ms"][2], 4.1)

    def test_moves_before_the_start_make_no_row(self):
        """Ten toggles before 0.9 s and ten after it, played from 0.9 s: the log holds the ten and
        the value before the start. Seen failing with every earlier value kept at 0: "ValueError: the
        wake at 0.1 ms took 1 steps with 1 values, where the file has 1 with 11"."""
        early, lane = toggles(100, 5, 10), toggles(100, 5, 10)
        file = smf([[HELD, *early, *((t + 900, b) for t, b in lane)]])
        rows, _ = sl.compare(log(*played(lane)), sl.smf_ccs(file), start_s=0.9)
        self.assertEqual([(r["from_ms"], r["planned"], counts(r)) for r in rows], [(100, 10, {"sent": 10})])

    def test_a_move_the_ceiling_lowers_was_sent_at_another_value(self):
        """A volume toggled between 120 and 64 with the speaker saver at 100. Seen failing with the
        value not compared: "(20, {'sent': 20}) != (20, {'sent': 10, 'sent_other': 10})"."""
        lane = toggles(100, 5, 20, cc=22, value=120)
        messages, wakes = played(lane)
        messages = [(at, bytes([0xB0, 22, min(b[2], 100)]), o) for at, b, o in messages]
        (row,) = table(messages, wakes, [VOLUME, *lane])
        self.assertEqual((row["planned"], counts(row)), (20, {"sent": 10, "sent_other": 10}))

    def test_moves_that_change_nothing_at_the_synth_are_not_called_merged(self):
        """A volume between 120 and 110, both over the ceiling of 100: one message leaves, and no wake
        counts a merge. Seen failing with every move that has no message called merged:
        "{'sent_other': 1, 'merged': 9}" for "{'sent_other': 1, 'no_message': 9}"."""
        lane = [(100 + 5 * k, bytes([0xB0, 22, 120 if k % 2 == 0 else 110])) for k in range(10)]
        wakes = [wake(0.1, 0, 0, 1)] + [wake(t + 0.2, t, t, 1) for t, _ in lane]
        messages = [(0.2, VOLUME[1], "accepted"), (100.25, bytes([0xB0, 22, 100]), "accepted")]
        (row,) = table(messages, wakes, [VOLUME, *lane])
        self.assertEqual((row["planned"], counts(row), row["worker_merged"]), (10, {"sent_other": 1, "no_message": 9}, 0))

    def test_a_value_sent_again_takes_no_move_s_message(self):
        """Twenty toggles 2 ms apart, one pair merged, and the last value sent again at 200 ms.
        Seen failing with every message given to a move: "{'sent': 18, 'merged': 2} != {'sent': 18,
        'merged': 2, 'extra': 1}"."""
        lane = toggles(100, 2, 20)
        messages, wakes = played(lane, merged={8})
        messages.append((200.0, bytes([0xB0, FINE, 64]), "accepted"))
        (row,) = table(messages, wakes, [HELD, *lane])
        self.assertEqual(counts(row), {"sent": 18, "merged": 2, "extra": 1})
        self.assertEqual(row["late_ms"][2], 0.25)

    def test_pots_that_leave_by_dump_are_not_judged(self):
        """A file that moves one TEMPERAMENT pot and nothing else, under the table and under the CC
        law. Seen failing with every control judged, "[(True, 8, 3)] != [(False, 8, 3)]", and with no
        pot judged, "(False, {'no_message': 8}) != (True, {'sent': 8})"."""
        first, lane = (0, bytes([0xB0, 57, 64])), toggles(100, 5, 8, cc=57)
        _, wakes = played(lane)
        messages = [(110.02, None, "accepted"), (120.02, None, "accepted"), (130.02, None, "accepted")]
        rows, about = sl.compare(log(messages, wakes), sl.smf_ccs(smf([[first, *lane]])))
        self.assertEqual([(r["judged"], r["planned"], r["dumps"]) for r in rows], [(False, 8, 3)])
        self.assertRegex(sl.report(rows, about), r"LEFT 57 .* 8   by dump, not judged: 3 41h dumps left")
        (row,) = table(*played(lane), [first, *lane], pot_law="cc")
        self.assertEqual((row["judged"], counts(row)), (True, {"sent": 8}))

    def test_the_demo_synth_is_named(self):
        """Seen failing with the demo synth's messages counted as refused, "[{'refused': 8}] !=
        [{'demo': 8}]", and with the line at the top left out: "DEMO SYNTH: .." not found."""
        lane = toggles(100, 5, 8)
        messages, wakes = played(lane)
        messages = [(at, b, "demo") for at, b, _ in messages]
        rows, about = sl.compare(log(messages, wakes), sl.smf_ccs(smf([[HELD, *lane]])))
        self.assertEqual([counts(r) for r in rows], [{"demo": 8}])
        text = sl.report(rows, about)
        self.assertIn("DEMO SYNTH: the app's stand-in took 8 of 8 messages. None of those left the app", text)
        self.assertIn("8 taken by the demo synth", text)

    def test_where_the_counts_do_not_say_which_control_merged_it_says_so(self):
        """FINE set at 110 ms waits in the queue until it is put back at 115: one merge, in the queue
        or of the volume beside it, which stays over its ceiling and sends nothing.
        Seen failing with a count taken as proof for more moves than it counts: "[{'sent': 6,
        'merged': 2}, .." for "[{'sent': 6, 'cannot_tell': 2}, .."."""
        fine = toggles(100, 5, 8)
        volume = [(100 + 5 * k, bytes([0xB0, 22, 120 if k % 2 == 0 else 110])) for k in range(8)]
        wakes = [wake(0.1, 0, 0, 1, ccs=2)] + [wake(t + 0.2, t, t, 1, ccs=2, staged_cancelled=int(t == 115)) for t, _ in fine]
        out = [(0.2, VOLUME[1], "accepted"), (100.24, bytes([0xB0, 22, 100]), "accepted")]
        out += [(t + 0.25, b, "accepted") for t, b in fine if t not in (110, 115)]
        rows, about = sl.compare(log(out, wakes), sl.smf_ccs(smf([[HELD, *fine], [VOLUME, *volume]])))
        self.assertEqual([counts(r) for r in rows], [{"sent": 6, "cannot_tell": 2}, {"sent_other": 1, "no_message": 4, "cannot_tell": 3}])
        self.assertIn("2 where the log cannot tell whether they left or merged", sl.report(rows, about))

    def test_a_message_long_after_a_move_is_not_the_move_s(self):
        """A volume at 120 and then 110, both 100 under the ceiling. Then 88 leaves, because a peak of
        the same file makes the third panel hot 410 ms later, or 20 ms later; or a preset sends 30,
        or 88, five seconds later. Seen failing with every message given to the newest move that had
        none: "{'sent_other': 2} != {'sent_other': 1, 'no_message': 1, 'extra': 1}", the worst
        lateness 410.2 ms, 20.2 ms and 4890 ms."""
        volume = [VOLUME, (100, bytes([0xB0, 22, 120])), (110, bytes([0xB0, 22, 110]))]
        for at, value, peak in ((520, 88, True), (130, 88, True), (5000, 30, False), (5000, 88, False)):
            with self.subTest(at=at, value=value):
                messages = [(0.2, VOLUME[1], "accepted"), (100.2, bytes([0xB0, 22, 100]), "accepted")]
                wakes = [wake(0.1, 0, 0, 1, ccs=1 + peak), wake(100.1, 100, 100, 1), wake(110.1, 110, 110, 1)]
                lanes = [volume]
                if peak:
                    lanes.append([(0, bytes([0xB2, 40, 64])), (at, bytes([0xB2, 40, 120]))])
                    messages += [(0.22, lanes[1][0][1], "accepted"), (at + 0.15, lanes[1][1][1], "accepted")]
                    wakes.append(wake(at + 0.1, at, at, 1))
                messages.append((at + 0.2, bytes([0xB0, 22, value]), "accepted"))
                row = [r for r in table(messages, wakes, *lanes) if r["control"] == VOLUME_1][0]
                self.assertEqual(counts(row), {"sent_other": 1, "no_message": 1, "extra": 1})
                self.assertAlmostEqual(row["late_ms"][2], 0.2)

    def test_a_knob_turned_after_the_file_hides_no_merge(self):
        """Ten FINE toggles whose last pair merged, then 80 sent by a preset at 5140 ms. Seen failing
        with the message given to the last move: "{'sent': 8, 'merged': 1, 'cannot_tell': 1} !=
        {'sent': 8, 'merged': 2, 'extra': 1}"."""
        lane = toggles(100, 5, 10)
        messages, wakes = played(lane, merged={8})
        (row,) = table([*messages, (5140.0, bytes([0xB0, FINE, 80]), "accepted")], wakes, [HELD, *lane])
        self.assertEqual(counts(row), {"sent": 8, "merged": 2, "extra": 1})

    def test_a_late_message_with_the_move_s_value_needs_a_full_queue(self):
        """The last move's value leaves 81 ms after its wake. With nothing else in the log it may be
        a hand's; with 35 CCs of another control every 10 ms the move had to wait for it.
        Seen failing with no limit on the wait, "{'sent': 6} != {'sent': 5, 'cannot_tell': 1}", and with
        the full queue not looked for, "{'sent': 5, 'cannot_tell': 1} != {'sent': 6}"."""
        lane = toggles(100, 5, 6)
        messages, wakes = played(lane)
        messages[-1] = (206.0, *messages[-1][1:])
        others = [(125.3 + k * 10 / 35, bytes([0xB2, FINE, k % 128]), "accepted") for k in range(280)]
        for more, said, worst in (([], {"sent": 5, "cannot_tell": 1}, 0.25), (others, {"sent": 6}, 81.0)):
            (row,) = table(sorted(messages + more), wakes, [HELD, *lane])
            self.assertEqual((counts(row), row["late_ms"][2]), (said, worst))

    def test_the_dump_that_carries_a_pot_s_last_move_is_counted(self):
        """One pot move at 200 ms: the dump of the late grid tick leaves at 213.02. Then the same with
        that dump 80 ms after the move, with none, with the control moving on at 212 before the dump
        and its own wake, and with the log read at 205. Seen failing with dumps counted for 10 ms
        after the last move: "0 41h dumps left" where 1 is looked for, and 1 where 2 are."""
        first, move, on = (0, bytes([0xB0, 57, 64])), (200, bytes([0xB0, 57, 80])), (212, bytes([0xB0, 57, 90]))
        taken = [wake(0.1, 0, 0, 1), wake(200.1, 200, 200, 1)]
        moved_on = [*taken, wake(213.1, 212, 212, 1)]
        for lane, wakes, dumps, ends, said in (
            ([first, move], taken, [150.0, 213.02], 8000, r"1 41h dumps left   1 steps"),
            ([first, move], taken, [213.02, 223.0], 8000, r"1 41h dumps left   1 steps"),
            ([first, move], taken, [150.0, 280.0], 8000, r"0 41h dumps left \(the next one 80\.0 ms after the last move\)"),
            ([first, move], taken, [150.0], 8000, r"0 41h dumps left \(none after the last move\)"),
            ([first, move], taken, [], 205, r"0 41h dumps left \(none after the last move, but the log was read too early to tell\)"),
            ([first, move, on], moved_on, [213.02, 223.0], 8000, r"2 41h dumps left   2 steps"),
        ):
            with self.subTest(said):
                made = log([(at, None, "accepted") for at in dumps], wakes, window={"from_ms": 900.0, "to_ms": 1000.0 + ends})
                self.assertRegex(sl.report(*sl.compare(made, sl.smf_ccs(smf([lane])))), said)

    def test_a_connect_among_the_moves_is_refused(self):
        """A device inquiry at the start, between two moves and 49 ms after the last one, at 135 ms;
        then 51 ms after it, and beside a file that moves only a pot, which is not judged. Seen failing
        with the check off, "SystemExit not raised"; with no end to the span, "the port reconnected at
        186 ms", and with the pots taken for judged, "the port reconnected at 117 ms"."""
        lane, pot = [HELD, *toggles(100, 5, 8)], [(0, bytes([0xB0, 57, 64])), *toggles(100, 5, 8, cc=57)]
        with tempfile.TemporaryDirectory() as d:
            j, m = os.path.join(d, "log.json"), os.path.join(d, "file.mid")
            for at, moved, refused in ((0.0, lane, True), (117.3, lane, True), (184.0, lane, True), (186.0, lane, False), (117.3, pot, False)):
                with self.subTest(at=at, pot=moved is pot):
                    messages, wakes = played(moved[1:])
                    made = log([] if moved is pot else messages, wakes)
                    made["messages"].append([99, 1000 + at, at, 0.02, "sysex_universal", None, 6, "accepted"])
                    with open(j, "w") as f:
                        json.dump(made, f)
                    with open(m, "wb") as f:
                        f.write(smf([moved]))
                    out = io.StringIO()
                    with contextlib.redirect_stdout(out), self.assertRaises(SystemExit) if refused else contextlib.nullcontext() as stopped:
                        sl.main([j, m])
                    if refused:
                        # A text as the exit code prints that line and exits with 1.
                        said = f"send_log.py: the port reconnected at {at:.0f} ms, so moves cannot be judged; play it again"
                        self.assertEqual((stopped.exception.code, out.getvalue()), (said, ""))
                    else:
                        self.assertIn("LEFT", out.getvalue())

    def test_a_move_that_puts_back_a_knob_turned_by_hand_is_left_open(self):
        """A hand sets FINE to 120, which leaves at 70 ms, and then to 55. The move at 80 ms puts back
        the 120 the synth has, and its wake counts that. Seen failing with that count not looked at:
        "({'sent': 2, 'no_message': 1, 'extra': 1}, 1) != ({'sent': 2, 'cannot_tell': 1, 'extra': 1},
        1)"."""
        lane = [HELD, (10, bytes([0xB0, FINE, 120])), (60, bytes([0xB0, FINE, 64])), (80, bytes([0xB0, FINE, 120]))]
        messages = [(10.2, lane[1][1], "accepted"), (60.2, lane[2][1], "accepted"), (70.0, lane[1][1], "accepted")]
        wakes = [wake(0.1, 0, 0, 1), wake(10.1, 10, 10, 1), wake(60.1, 60, 60, 1), wake(80.1, 80, 80, 1, cancelled=1)]
        (row,) = table(messages, wakes, lane)
        self.assertEqual((counts(row), row["worker_merged"]), ({"sent": 2, "cannot_tell": 1, "extra": 1}, 1))

    def test_a_long_file_takes_no_longer_a_move(self):
        """Controls that send nothing for 20,000 moves: a pot toggled every 2 ms with a dump every 10,
        and a volume between 120 and 110 under the ceiling. Each took under a second when written; the
        limit leaves room for a slow computer. Seen failing with every wake walking back over all that
        waited: "40.441914 not less than 10" for the pot and 39.9 s for the volume."""
        n = 20_000
        dumps = [(110.0 + 10 * k, None, "accepted") for k in range(n // 5)]
        capped = [(100 + 2 * k, bytes([0xB0, 22, 110 + 10 * (k % 2)])) for k in range(n)]
        for name, first, lane, messages in (
            ("pot", (0, bytes([0xB0, 57, 64])), toggles(100, 2, n, cc=57), dumps),
            ("volume", VOLUME, capped, [(0.2, VOLUME[1], "accepted"), (100.2, bytes([0xB0, 22, 100]), "accepted")]),
        ):
            with self.subTest(name):
                wakes = [wake(0.1, 0, 0, 1)] + [wake(t + 0.1, t, t, 1) for t, _ in lane]
                made, ccs = log(messages, wakes, window={"from_ms": 900.0, "to_ms": 60_000.0}), sl.smf_ccs(smf([[first, *lane]]))
                began = time.process_time()
                (row,), _ = sl.compare(made, ccs)
                self.assertLess(time.process_time() - began, 10)
                self.assertEqual((row["planned"], row["judged"]), (n, name == "volume"))

    def test_the_playback_can_be_a_name_alone(self):
        """The start then comes from any row's two times. Seen failing with a bare name not read:
        "False is not true", the report without its first line."""
        lane = toggles(100, 5, 8)
        for playback in ("toggles", log([], [])["playback"]):
            rows, about = sl.compare(log(*played(lane), playback=playback), sl.smf_ccs(smf([[HELD, *lane]])))
            self.assertEqual([counts(r) for r in rows], [{"sent": 8}])
            self.assertAlmostEqual(rows[0]["late_ms"][2], 0.25)
            self.assertTrue(sl.report(rows, about).startswith("played: toggles\n"))

    def test_a_move_that_puts_back_what_a_preset_left_waiting_is_one_merge(self):
        """A preset's 102 waits in the queue, the file's first value is the same 102, and its first
        move goes back to the 64 the synth has. The worker counts that move in `cancelled` and the
        preset's value in `staged_untimed`. Then the same with a move to 30, which leaves. Seen
        failing with merge_count adding staged_untimed: "({'merged': 1}, 2) != ({'merged': 1}, 1)"."""
        first = (0, bytes([0xB0, FINE, 102]))
        for value, count, messages, said in ((64, 1, [], ({"merged": 1}, 1)), (30, 0, [(100.2, 30)], ({"sent": 1}, 0))):
            with self.subTest(value=value):
                wakes = [wake(0.1, 0, 0, 1), wake(100.1, 100, 100, 1, cancelled=count, staged_untimed=1)]
                messages = [(at, bytes([0xB0, FINE, v]), "accepted") for at, v in messages]
                (row,) = table(messages, wakes, [first, (100, bytes([0xB0, FINE, value]))])
                self.assertEqual((counts(row), row["worker_merged"]), said)

    def test_a_step_back_to_the_value_before_a_dump_is_sent(self):
        """The move to 102 waits past the budget and a dump carries it, so its own CC counts for
        nothing when the move back to 64 takes its place, and that one leaves: the synth has 102 by
        then. Seen failing with the value before the dump taken for the synth's: "({'sent': 2,
        'no_message': 1, 'cannot_tell': 1, 'extra': 1}, 0) != ({'sent': 3, 'no_message': 1}, 0)"."""
        lane = [HELD, (50, bytes([0xB0, FINE, 30])), (90, bytes([0xB0, FINE, 64])), *toggles(100, 10, 2)]
        messages = [(50.2, lane[1][1], "accepted"), (90.2, lane[2][1], "accepted"), (105.0, None, "accepted"), (110.2, lane[4][1], "accepted")]
        wakes = [wake(0.1, 0, 0, 1), wake(50.1, 50, 50, 1), wake(90.1, 90, 90, 1), wake(100.1, 100, 100, 1),
                 wake(110.1, 110, 110, 1, staged_untimed=1)]
        (row,) = table(messages, wakes, lane)
        self.assertEqual((counts(row), row["worker_merged"]), ({"sent": 3, "no_message": 1}, 0))

    def test_a_panel_hot_for_one_step_of_a_wake_moves_the_ceiling(self):
        """A peak goes to 120 and back in one wake; the saver judges after each step. Seen failing with
        only the last value of a wake looked at: "([], [0.1]) != ([106.0], [0.1, 106.0])"."""
        lane = [(0, 64), (100, 120), (105, 64)]
        made = sl.Log(log([], [wake(0.1, 0, 0, 1), wake(106.0, 100, 105, 2, replaced=1, cancelled=1)]))
        made.heat({("LEFT", 40): lane})
        self.assertEqual((made.hotter, made.cooler), ([106.0], [0.1, 106.0]))

    def test_the_values_of_one_ms_are_one_step(self):
        """FINE set to 102 and 30 in the same ms, then to 90 and back to 30 in another: the worker sees
        one move, to 30. Seen failing with each value taken for a move: "(4, {'sent': 1,
        'cannot_tell': 3}) != (1, {'sent': 1})"."""
        lane = [HELD, *((t, bytes([0xB0, FINE, v])) for t, v in ((100, 102), (100, 30), (110, 90), (110, 30)))]
        wakes = [wake(0.1, 0, 0, 1), wake(100.1, 100, 100, 1, ccs=2), wake(110.1, 110, 110, 1, ccs=2)]
        (row,) = table([(100.2, lane[2][1], "accepted")], wakes, lane)
        self.assertEqual((row["planned"], counts(row)), (1, {"sent": 1}))

    def test_the_made_up_worker_counts_a_pair_as_the_app_s_does(self):
        """Two values of one CC that the synth has at 10, each set by a timed step or another way: the
        messages that leave, the moves merged and the other values that never left, as
        `only_the_moves_of_timed_steps_count_as_merged` in scheduler.rs has them. Seen failing with
        every waiting value taken for a timed step's: "(1, 1, 0) != (1, 0, 1) : [(False, 20), (True,
        30)]"."""
        for first, second, said in (
            ((True, 20), (True, 30), (1, 1, 0)),
            ((False, 20), (True, 30), (1, 0, 1)),
            ((True, 20), (False, 30), (1, 1, 0)),
            ((False, 20), (False, 30), (1, 0, 1)),
            ((True, 20), (True, 10), (0, 2, 0)),
            ((False, 20), (True, 10), (0, 1, 1)),
            ((True, 20), (False, 10), (0, 1, 0)),
            ((False, 20), (False, 10), (0, 0, 1)),
        ):
            n = LANES[0]
            w = MadeUpWorker(random.Random(0), {n: [(0, 10), (1, 20), (2, 30)]}, [])
            w.live, w.sent, w.c = {n: 10}, {n: 10}, collections.Counter()
            for i, (timed, value) in enumerate((first, second)):
                was, w.live[n] = w.live[n], value
                if timed:
                    w.step(n, was, value, i + 1)
                w.stage(n)
            c = w.c
            merged = c["replaced"] + c["cancelled"] + c["staged_replaced"] + 2 * c["staged_cancelled"] + c["staged_dropped"]
            self.assertEqual((len(w.queue), merged, c["staged_untimed"]), said, [first, second])

    def simulated(self, worlds, lossy=False):
        """Lay the log of each of `worlds`, (seed, controls, troubles), beside its file, hold the
        script to the truth and count the moves by what it says of them."""
        said = collections.Counter()
        for seed, names, odds in worlds:
            rng = random.Random(seed)
            w = MadeUpWorker(rng, random_lanes(rng, names), odds).run()
            keep = {}
            if lossy:
                kept = rng.choice(["messages", "wakes"])
                keep = {"keep_" + kept: rng.randint(len(getattr(w, kept)) // 2, len(getattr(w, kept)))}
            made, lanes = sl.Log(w.log(**keep)), sl.played(w.file())
            made.check_file(lanes)
            for n, (lane, fates, hand) in sl.settle(made, lanes).items():
                if not lane.judged:
                    continue
                for i in range(1, len(fates)):
                    where = f"seed {seed} {odds} {n} move {i} at {lane.times[i]} ms"
                    said[fates[i]] += 1
                    if fates[i] == "cannot_tell" or lossy and fates[i] == "not_in_log":
                        continue
                    self.assertEqual((fates[i], hand.get(i)), (w.fate[n][i], w.hand[n].get(i)), where)
                if not lossy and "cannot_tell" not in fates:
                    self.assertEqual(len(lane.extra), w.extra[n], f"seed {seed} {odds} {n}")
            if not lossy:
                rows, _ = sl.compare(w.log(), w.file())
                for r in rows:
                    self.assertEqual(sum(r[f] for f in sl.FATES), r["planned"], f"seed {seed}")
        return said

    def test_the_fates_are_the_ones_a_made_up_worker_knows(self):
        """400 worlds with known merges, clamps, dumps, refusals and late ticks. Where the script names
        a fate it is the true one, with the true hand-off time, and it says "cannot tell" of fewer
        than 10 in a hundred. Seen failing with a count taken as proof for more moves than it counts,
        with every move that has no message called merged, and with the dumps not looked at, each
        "('merged', None) != ('no_message', None)", and with a wake taken to serve all that was due
        when it began: "ValueError: the wake at 49.5 ms took 1 steps with 2 values, where the file
        has 3 with 7"."""
        said = self.simulated(some_worlds(400))
        self.assertLess(said["cannot_tell"], 0.1 * said.total(), said)
        self.assertTrue(all(said[f] for f in ("sent", "sent_other", "merged", "no_message", "refused")), said)

    def test_what_the_saver_or_a_hand_sends_is_no_move_s(self):
        """400 worlds with a volume whose ceiling moves with the peaks of the file, or with a preset
        after the last step. Seen failing with every message given to the newest move that had none:
        "('sent_other', 693.061) != ('no_message', None)"."""
        said = self.simulated(saver_worlds(400))
        self.assertLess(said["cannot_tell"], 0.1 * said.total(), said)
        self.assertTrue(all(said[f] for f in ("sent", "sent_other", "merged", "no_message", "refused")), said)
        self.simulated(saver_worlds(200), lossy=True)

    def test_a_ceiling_that_comes_down_proves_no_merge(self):
        """Worlds in which the volume's ceiling falls in a wake that counts merges of its own steps
        (675) and while a value waits (2670). Seen failing with the ceiling's own changes not looked
        for in the counts, "('merged', None) != ('no_message', None)" and the reverse."""
        for seed in (675, 2670):
            with self.subTest(seed):
                self.simulated(w for w in saver_worlds(seed + 1) if w[0] == seed)

    def test_a_plain_run_is_told_in_full(self):
        """One control and late ticks, 200 times: no move is left open. Seen failing with a wake taken
        to serve all that was due when it began: ".. 'cannot_tell', 'cannot_tell', 'merged', .." for
        ".. 'sent', 'merged', 'merged', .."."""
        for seed in range(200):
            rng = random.Random(seed)
            w = MadeUpWorker(rng, random_lanes(rng, LANES[:1]), ["late"]).run()
            ((_, fates, _),) = sl.settle(sl.Log(w.log()), sl.played(w.file())).values()
            self.assertEqual(fates[1:], w.fate[LANES[0]][1:], f"seed {seed}")

    def test_a_value_waiting_from_a_preset_is_told_from_the_file_s(self):
        """300 worlds in which a preset's values still wait when the file starts, so a value no step
        set meets one a step did. Seen failing with every waiting value of the script's own worker
        taken for a timed step's: "('merged', None) != ('no_message', None)"."""
        said = self.simulated(preset_worlds(300))
        self.assertLess(said["cannot_tell"], 0.1 * said.total(), said)
        self.simulated(preset_worlds(150), lossy=True)

    def test_rare_worlds(self):
        """One world for each rule that a few hundred random ones seldom reach. Each was seen failing
        with its rule off, with the two fates named beside it: what the script said, and the truth."""
        crowded = ["tight", "blocked", "late"]
        everything = [*crowded, "ceiling", "held", "hand", "preset"]
        heated = (*LANES[:2], PEAKS[0])
        for rule, seed, names, odds in (
            # "merged", "no_message"
            ("a new value may leave a volume at its ceiling", 5, LANES, ["late", "ceiling"]),
            # "no_message", "merged"
            ("a hold can count one value in the queue and one after it", 591, LANES[:1], everything),
            # "no_message", "merged"
            ("any change of a volume may be the one that waited", 3040, LANES[:2], everything),
            # "merged", "no_message"
            ("a value that a dump carried is in no merge count", 12381, LANES[:1], everything),
            # "merged", "sent"
            ("a value that waited may leave for a change back to it", 342, LANES[:1], crowded),
            # "merged", "no_message"
            ("the synth may not have had the file's first value", 1889, LANES[:2], everything),
            # "merged", "no_message"
            ("the ceiling can come down in the wake of the last message, and its value waits in the queue", 16, heated, [*crowded, "ceiling"]),
            # "merged", "no_message"
            ("the ceiling's value can wait for a send step too", 4057, heated, [*crowded, "ceiling"]),
            # "no_message", "merged"
            ("a volume can be back at the ceiling's value while that waits", 10270, heated, [*crowded, "ceiling"]),
        ):
            with self.subTest(rule):
                self.simulated([(seed, names, odds)])

    def test_what_a_cut_log_lost_is_not_guessed(self):
        """200 of those worlds with the oldest messages or wakes overwritten, and world 278. Seen
        failing with no message taken as lost, "('no_message', None) != ('sent', 38.243)", and with a
        control's value taken as known after the gap, in 278 "('merged', None) != ('no_message',
        None)"."""
        self.assertGreater(self.simulated(some_worlds(200), lossy=True)["not_in_log"], 0)
        self.simulated((w for w in some_worlds(279) if w[0] == 278), lossy=True)

    def test_controls_are_kept_apart_and_a_mixer_control_is_found_on_the_global_channel(self):
        """The same CC on two panels, a mixer volume that leaves on channel 5, a CC no knob has, and
        a control held under a ceiling. Seen failing with the mixer looked for on channel 1: its row
        reads {'no_message': 8} for {'sent': 4, 'sent_other': 4}."""
        left, center = toggles(100, 5, 8), toggles(100, 5, 8, channel=1)
        volume = toggles(100, 5, 8, cc=22, value=120)
        none = toggles(100, 5, 8, cc=7)
        held = [HELD, (0, bytes([0xB1, FINE, 64])), (0, bytes([0xB0, 22, 64])), (0, bytes([0xB0, 7, 64]))]
        file = smf([held + sorted(left + center + volume + none, key=lambda e: e[0])])
        out = [(t + 0.5, b, "accepted") for t, b in left + center]
        out += [(t + 0.5, bytes([0xB4, 22, min(b[2], 100)]), "accepted") for t, b in volume]
        wakes = [wake(0.1, 0, 0, 1, ccs=3)] + [wake(t + 0.4, t, t, 1, ccs=3) for t, _ in left]
        rows, _ = sl.compare(log(sorted(out, key=lambda m: m[0]), wakes, global_channel=5), sl.smf_ccs(file))
        got = {r["control"]: counts(r) for r in rows}
        self.assertEqual(got, {("LEFT", FINE): {"sent": 8}, ("CENTER", FINE): {"sent": 8}, ("mixer", 22): {"sent": 4, "sent_other": 4}})

    def test_the_file_s_tempo_running_status_and_start(self):
        """A tempo change in another track, running status, a SysEx and a note between; then a
        window that starts inside the file, its control's value before it set at 0. Seen failing with
        a SysEx skipped from where its length starts: the last change at 4063.37 s, not 1.5 s."""
        tempo = [(480, b"\xff\x51\x03" + (1_000_000).to_bytes(3, "big"))]
        lane = [(0, bytes([0xB0, FINE, 64])), (240, bytes([FINE, 70])), (240, b"\xf0\x02\x42\xf7"), (480, bytes([0x90, 60, 100])),
                (480, b"\xc0\x05"), (960, bytes([0xB0, FINE, 80]))]
        ccs = sl.smf_ccs(smf([tempo, lane], division=480))
        self.assertEqual(ccs, [(0.0, 0, FINE, 64), (0.25, 0, FINE, 70), (1.5, 0, FINE, 80)])
        self.assertEqual(sl.moves(ccs), {("LEFT", FINE): [(250, 70), (1500, 80)]})
        self.assertEqual(sl.played(ccs, 1.0), {("LEFT", FINE): [(0, 70), (500, 80)]})
        self.assertEqual(sl.moves(ccs, 1.0), {("LEFT", FINE): [(500, 80)]})
        for bad in (b"RIFF" + bytes(20), smf([lane], division=0xE728)):
            self.assertRaises(ValueError, sl.smf_ccs, bad)

    def test_of_the_values_before_the_start_only_the_last_is_played(self):
        """Ten toggles before 0.9 s and ten from it. Seen failing with every value before the start
        kept at 0: "[(0, 102), (0, 64), (0, 102), .." for "[(100, 102), (105, 64), ..", a block of
        moves the app never planned."""
        lane = toggles(100, 5, 10) + toggles(1000, 5, 10)
        got = sl.moves(sl.smf_ccs(smf([[HELD, *lane]])), 0.9)[("LEFT", FINE)]
        self.assertEqual(got, [(100 + 5 * k, 102 if k % 2 == 0 else 64) for k in range(10)])

    def test_a_time_half_way_between_two_ms_rounds_as_the_app_rounds_it(self):
        """12 ticks of 480 at 120 BPM are 12.5 ms, which Rust's round takes away from zero. Seen
        failing with Python's round, which takes the even one: "12 != 13"."""
        ccs = sl.smf_ccs(smf([[HELD, (12, bytes([0xB0, FINE, 70]))]], division=480))
        self.assertEqual(sl.moves(ccs)[("LEFT", FINE)][0][0], 13)

    def test_blocks_end_where_the_spacing_changes(self):
        """Seen failing with spacings let within 1 ms: "([(0, 10, 3)], [10])", one block for two."""
        self.assertEqual(sl.blocks([0, 3, 6, 9, 12, 14, 16, 18, 20, 22, 500]), ([(0, 5, 3), (5, 10, 2)], [10]))
        self.assertEqual(sl.blocks([0, 250, 252, 254, 256, 258]), ([(1, 6, 2)], [0]))
        self.assertEqual(sl.blocks([5]), ([], [0]))
        self.assertEqual(sl.blocks([5, 7]), ([], [0, 1]))

    def test_a_log_that_cannot_be_laid_beside_the_file_is_refused(self):
        """Seen failing with the check on the format, the playback, the channel mode, the pot law or
        the file's steps switched off, one at a time: "ValueError not raised"; with the one on the
        columns off: "KeyError: 'last_due_ms'"."""
        lane = toggles(100, 5, 8)
        ccs, (messages, wakes) = sl.smf_ccs(smf([[HELD, *lane]])), played(lane)
        for over, why in (
            ({"format": "ps3300 send log 1"}, "format 'ps3300 send log 1', not 'ps3300 send log 2'"),
            ({"playback": None}, "no MIDI file playback"),
            ({"playback": {"kind": "trajectory", "started_ms": 0}}, "no MIDI file playback"),
            ({"multi_channel": False}, "single-channel"),
            ({"pot_law": None}, "pot_law"),
            ({"wake_columns": ["was" if c == "last_due_ms" else c for c in WAKE_COLUMNS]}, "the log lacks last_due_ms"),
        ):
            with self.subTest(why), self.assertRaisesRegex(ValueError, why):
                sl.compare(log(messages, wakes, **over), ccs)
        with self.assertRaisesRegex(ValueError, "another file, another --start-s"):
            sl.compare(log(messages, wakes), ccs, start_s=0.05)
        with self.assertRaisesRegex(ValueError, "another file, another --start-s"):
            table(messages, wakes, [HELD, *toggles(100, 7, 8)])

    def test_the_command_prints_the_table(self):
        lane = toggles(100, 5, 8)
        with tempfile.TemporaryDirectory() as d:
            j, m = os.path.join(d, "log.json"), os.path.join(d, "file.mid")
            with open(j, "w") as f:
                json.dump(log(*played(lane, merged={2})), f)
            with open(m, "wb") as f:
                f.write(smf([[HELD, *lane]]))
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                sl.main([j, m])
        self.assertRegex(out.getvalue(), r"LEFT 34 +5 +100 +135 +8 +6 +0 +2 +0 +0 +0\.25 +0\.25 +0\.25   8 steps, values merged: 2\n")

    def test_the_controls_are_the_app_s(self):
        """The CC lists against cc.rs, the saver's numbers against safety.rs and the budget against
        scheduler.rs. Seen failing with CC 95 left out of PANEL_CCS: the two sets differ, "94}) != {.. 95}"."""
        with open(os.path.join(ROOT, "crates/ps3300-core/src/cc.rs")) as f:
            mixer, panel = f.read().split("pub mod mixer")[1].split("pub mod panel")
        named = lambda src: {int(n) for n in re.findall(r"pub const \w+: u8 = (\d+);", src)}
        pots = re.search(r"TEMPERAMENT: \[u8; 12\] = \[([\d, ]+)\]", panel).group(1)
        self.assertEqual(sl.MIXER_CCS, named(mixer))
        self.assertEqual(sl.POTS, {int(n) for n in pots.split(",")})
        self.assertEqual(sl.PANEL_CCS, named(panel) | sl.POTS)
        names = re.search(r"CH_VOLUME: \[u8; 3\] = \[(.*?)\]", mixer).group(1).split(", ")
        number = lambda name, src: int(re.search(rf"const {name}: \w+ = (\d+);", src).group(1))
        self.assertEqual(sl.VOLUMES, {number(n, mixer) for n in names})
        with open(os.path.join(ROOT, "crates/ps3300-core/src/safety.rs")) as f:
            safety = f.read()
        with open(os.path.join(ROOT, "crates/ps3300-midi/src/scheduler.rs")) as f:
            self.assertEqual(sl.PER_TICK, number("MAX_PER_TICK", f.read()))
        self.assertEqual(sl.CAPS, (number("CAP_STACKED", safety), number("CAP_SINGLE", safety)))
        extreme = number("EXTREME_THRESHOLD", safety)
        self.assertEqual(sl.HOT_PANEL, {number("DLPF_PEAK", panel): extreme, number("RESO_INT", panel): extreme})
        self.assertIn("CH_ON[p])] >= 64", safety)
        self.assertEqual(sl.HOT_MIXER, {number(f"CH{k}_ON", mixer): 64 for k in (1, 2, 3)})

    def test_a_connect_and_nothing_else_sends_the_inquiry_the_script_looks_for(self):
        """`on_connected` in engine.rs, and the kind send_log.rs gives it. The other one in engine.rs is
        `try_device_inquiry`, which only tests call. Seen failing with the script looking for
        sysex_other: "Regex didn't match"."""
        with open(os.path.join(ROOT, "crates/ps3300-midi/src/engine.rs")) as f:
            engine = f.read().split("\nmod tests {")[0]
        self.assertEqual(len(re.findall(r"sysex::DEVICE_INQUIRY", engine)), 2)
        self.assertIn("self.send_raw(&sysex::DEVICE_INQUIRY)", engine.split("fn on_connected(")[1].split("\n    }\n")[0])
        with open(os.path.join(ROOT, "crates/ps3300-midi/src/send_log.rs")) as f:
            self.assertRegex(f.read(), rf'0x7E \{{\s*"{sl.INQUIRY}"')

    def test_the_format_and_the_columns_are_the_app_s(self):
        """What is read here against the file's writer. Seen failing beside a writer of format 1:
        "'ps3300 send log 1' != 'ps3300 send log 2'"."""
        with open(os.path.join(ROOT, "crates/ps3300-mcp/src/send_log_file.rs")) as f:
            src = f.read()
        self.assertEqual(re.search(r'const FORMAT: &str = "(.*?)";', src).group(1), sl.FORMAT)
        self.assertTrue('"pot_law"' in src or "pot_law:" in src, "the writer names no pot_law")
        for name, read in (("MESSAGE_COLUMNS", sl.READ_MESSAGE), ("WAKE_COLUMNS", sl.READ_WAKE)):
            listed = re.search(name + r": \[&str; \d+\] = \[(.*?)\];", src, re.S).group(1)
            self.assertEqual(read - set(re.findall(r'"(\w+)"', listed)), set())


if __name__ == "__main__":
    unittest.main()
