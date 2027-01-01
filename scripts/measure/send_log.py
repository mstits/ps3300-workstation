"""Lay the MIDI worker's send log beside the .mid file that played: which moves left the app, which
merged before they left, and how late each one went.

    python3 -I scripts/measure/send_log.py LOG.json FILE.mid [--start-s S] [--min-moves N]

LOG.json is what get_synth_status_and_patch writes with {"send_log": {}} after play_midi_file played
FILE.mid with channel_routing true. --start-s is the start_s of that call. No synth, no app.

A move is a control change in the file that changes its control's value. The first value a control
gets is not counted: whether it changes anything depends on what the synth held. The worker plays
the values of one ms as one step, so only the last of them can be a move. Moves of one control at
one even spacing make a block (--min-moves of them, default 5, spacings within 2%); the control's
other moves are on its "rest" row. Times count from the playback's start as the log gives it, not
from the first message, so a first move that never left does not shift the others.

A message belongs to the newest move a wake had taken when it left, by the last_due_ms of the wakes,
not by the clock: a late grid tick takes only the moves due up to its place on the grid. It must
have the move's value, or 100 or 88 for a volume set higher, and the move must still have been
waiting: one that leaves over 50 ms after the wake that took the move is not called the move's
unless the log shows the queue full all that time. Each move is counted once, under one of these,
and a column or a note after the worker's gives the number:

  sent         the port took a message with the move's value
  other value  the port took its message, with another value (the speaker saver's ceiling)
  merged       no message, and the wakes' counts show that another value took its place, or put it
               back, before it left
  no message   none, and no wake counts a merge of it: the synth had the value already (two values
               over the saver's ceiling), a dump carried it, or it never left
  refused      the port did not take its message, or no port was open
  demo synth   the app's stand-in took its message; nothing left the app
  cannot tell  the wakes count merges, but fewer or more than the moves they may be, and the counts
               do not say which control merged; or a message left that may be the move's or not
  not in log   overwritten before it was read, read too early, or the playback was stopped

The other columns:

  planned      moves in the file
  extra        messages of this control that carry no move: a knob turned by hand, a preset loaded, a
               volume the speaker saver turned down because a peak or resonator move made a panel hot
  late ms      from a move's time to the hand-off of its message: middle, 95th in a hundred, worst
  worker       what the worker counted in the wakes that served the block, all controls together:
               timed steps taken, and values replaced or cancelled, in the queue too

TEMPERAMENT pots under the pot law table leave inside 41h dumps, never as CCs. They are not judged;
the row gives how many dumps left from the wake that took its first move to the first dump after
its last one, and says so when that dump came late or not at all.

A value that no move set and that never left (a knob turned by hand, a preset, what a dump had
carried) is in the wake column staged_untimed. It is no merge and is not in the worker column. The
volumes the speaker saver turns down, after any step of a wake, are counted with the file's moves.

A connect sends the synth's values and the app's afresh, so a log with one between the playback's
start and its last judged move is refused: play the file again. The log starts with the playback, so
it does not show a connect just before it: wait until the app has read the synth.

Leave the knobs alone while the file plays. One turned by hand, or an edit buffer read from the
synth, changes what the next moves do, the log does not always show it, and a move beside it can get
the wrong one of "merged" and "no message".

"sent" means the port took the message. What CoreMIDI, USB and the synth did with it is not in the
log.
"""
import argparse
import bisect
import collections
import itertools
import json
import math
import sys

FORMAT = "ps3300 send log 2"
# The columns read here, by name; the file may hold more.
COUNTS = ("controls", "ccs", "replaced", "cancelled", "staged_replaced", "staged_cancelled", "staged_dropped", "staged_untimed")
READ_MESSAGE = frozenset(["number", "at_ms", "since_start_ms", "kind", "bytes", "outcome"])
READ_WAKE = frozenset(["at_ms", "since_start_ms", "late_ms", "last_due_ms", *COUNTS])
FATES = ("sent", "sent_other", "merged", "no_message", "refused", "demo", "cannot_tell", "not_in_log")
# The kind of a device inquiry. Every connect sends one (`on_connected` in
# crates/ps3300-midi/src/engine.rs), and nothing else in the app does.
INQUIRY = "sysex_universal"
# The controls play_midi_file plays: cc::mixer::ALL on channel 1 of the file and cc::panel::ALL on
# channels 1 to 3 (crates/ps3300-core/src/cc.rs). The mixer's leave on the global channel.
MIXER_CCS = frozenset([*range(16, 21), *range(22, 29)])
PANEL_CCS = frozenset([*range(33, 38), *range(39, 63), *range(80, 86), *range(88, 96)])
# What the speaker saver holds down, cc::mixer::CH_VOLUME, and the values it holds it at, CAP_SINGLE
# and CAP_STACKED (crates/ps3300-core/src/safety.rs).
VOLUMES = frozenset(range(22, 25))
CAPS = (88, 100)
OVER = frozenset(range(CAPS[0], 128))
# The controls that make a panel hot, by the value they do it from: cc::mixer::CH_ON, and
# cc::panel::DLPF_PEAK and RESO_INT.
HOT_MIXER = {18: 64, 19: 64, 20: 64}
HOT_PANEL = {40: 96, 50: 96}
# The TEMPERAMENT pots, cc::panel::TEMPERAMENT.
POTS = frozenset([*range(57, 63), *range(80, 86)])
PANELS = ("LEFT", "CENTER", "RIGHT")
MIN_MOVES = 5
SPACING = 0.02
# Times in the log are rounded to 0.001 ms, and a wake's first due time is the difference of two.
ROUNDING_MS = 0.002
# The worker's grid, and the CCs it sends at most from one grid tick to the next (MAX_PER_TICK in
# crates/ps3300-midi/src/scheduler.rs).
GRID_MS = 10
PER_TICK = 35
# How long after the wake that took a move its message, or the dump that carries it, can be expected:
# over the 10 ms a program change holds messages back and a grid tick after it. A move taken this
# shortly before the log was read may have left after it.
SETTLE_MS = 50


def smf_ccs(data):
    """Every control change of a Standard MIDI File as (seconds, channel 0 to 15, cc, value), track
    by track in the file's order."""
    if data[:4] != b"MThd" or len(data) < 14:
        raise ValueError("not a Standard MIDI File")
    size = int.from_bytes(data[4:8], "big")
    kind, _, division = (int.from_bytes(data[i:i + 2], "big") for i in (8, 10, 12))
    if kind > 1 or division & 0x8000 or division == 0:
        raise ValueError("only formats 0 and 1 with ticks per quarter are read")
    at, tempos, found = 8 + size, [], []
    while at + 8 <= len(data):
        name, n = data[at:at + 4], int.from_bytes(data[at + 4:at + 8], "big")
        if name == b"MTrk":
            _track(data[at + 8:at + 8 + n], tempos, found)
        at += 8 + n
    # (tick, seconds there, microseconds a quarter from there). The arithmetic is TempoMap's in
    # crates/ps3300-core/src/smf.rs, step for step: in another order a time half way between two
    # whole ms can round to the other one, and the move would be looked for in the wrong wake.
    marks = [(0, 0.0, 500_000)]

    def seconds(tick):
        t0, s0, us = marks[bisect.bisect_right(marks, tick, key=lambda m: m[0]) - 1]
        return s0 + float(tick - t0) * float(us) / 1e6 / division

    for tick, us in sorted(tempos, key=lambda t: t[0]):
        marks.append((tick, seconds(tick), us))

    return [(seconds(t), ch, cc, v) for t, ch, cc, v in found]


def _track(d, tempos, found):
    i, tick, status = 0, 0, 0

    def number():
        nonlocal i
        n = 0
        while True:
            b = d[i]
            i += 1
            n = n << 7 | b & 0x7F
            if b < 0x80:
                return n

    while i < len(d):
        tick += number()
        if d[i] >= 0x80:
            status = d[i]
            i += 1
        if status == 0xFF:
            what = d[i]
            i += 1
            n = number()
            if what == 0x51:
                tempos.append((tick, int.from_bytes(d[i:i + n], "big")))
            i += n
            if what == 0x2F:
                return
        elif status in (0xF0, 0xF7):
            n = number()
            i += n
        elif status >= 0x80:
            if status & 0xF0 == 0xB0:
                found.append((tick, status & 0x0F, d[i], d[i + 1]))
            i += 1 if status & 0xF0 in (0xC0, 0xD0) else 2
        else:
            raise ValueError("a track starts without a status byte")


def lane_of(channel, cc, mixer_channel):
    """The control a CC names, as (row, cc), or None when no knob has it."""
    if channel == mixer_channel and cc in MIXER_CCS:
        return ("mixer", cc)
    if channel < 3 and cc in PANEL_CCS:
        return (PANELS[channel], cc)
    return None


def played(ccs, start_s=0.0):
    """Per control, what play_midi_file plays of it (`file_controls` in
    crates/ps3300-mcp/src/server.rs): (whole ms from the start, value) in order. Of the values
    before the start only the last is played, at 0 and ahead of the rest."""
    before, after = {}, {}
    for s, ch, cc, v in ccs:
        lane = lane_of(ch, cc, 0)
        if lane is None:
            continue
        if s < start_s:
            if lane not in before or before[lane][0] <= s:
                before[lane] = (s, v)
        else:
            ms = (s - start_s) * 1000
            whole = math.floor(ms)
            after.setdefault(lane, []).append((whole + (ms - whole >= 0.5), v))
    out = {lane: [(0, v)] for lane, (_, v) in before.items()}
    for lane, evs in after.items():
        out.setdefault(lane, []).extend(sorted(evs, key=lambda e: e[0]))
    return out


def changes(evs):
    """The first value of a control and every later one that differs from the one before it. The
    values of one ms are one step, which leaves the control at the last of them."""
    evs = [e for e, after in itertools.zip_longest(evs, evs[1:]) if after is None or after[0] != e[0]]
    return evs[:1] + [e for e, was in zip(evs[1:], evs) if e[1] != was[1]]


def moves(ccs, start_s=0.0):
    """Per control that moves, the times in ms from the start and the values of its moves."""
    out = {lane: changes(evs)[1:] for lane, evs in played(ccs, start_s).items()}
    return {lane: evs for lane, evs in out.items() if evs}


def blocks(times, min_moves=MIN_MOVES):
    """The runs of even spacing in `times` as (first index, end index, spacing), and the indices
    left over."""
    runs, rest, i = [], [], 0
    while i < len(times):
        j = i + 1
        if j < len(times):
            step = times[j] - times[i]
            while j + 1 < len(times) and abs(times[j + 1] - times[j] - step) <= SPACING * step:
                j += 1
        if j < len(times) and j - i + 1 >= min_moves:
            runs.append((i, j + 1, step))
            i = j + 1
        else:
            rest.append(i)
            i += 1
    return runs, rest


def share(values, part):
    """The value `part` in a hundred of the way up `values`, None with none."""
    s = sorted(values)
    return s[(len(s) - 1) * part // 100] if s else None


Message = collections.namedtuple("Message", "at value outcome")
Wake = collections.namedtuple("Wake", ("at", "first", "last", *COUNTS))
# One wake's part of a control: the wake's place in `Log.steps`, when it began, the first and the
# last change it took, and whether the change before the first one is known to be taken.
Took = collections.namedtuple("Took", "step at first last known")


class Log:
    """What the table needs of a send log, every time in ms from the playback's start."""

    def __init__(self, log):
        if log.get("format") != FORMAT:
            raise ValueError(f"not a send log this script reads (format {log.get('format')!r}, not {FORMAT!r})")
        playback = log["playback"]
        kind = playback.get("kind", "midi_file") if isinstance(playback, dict) else "midi_file"
        col = {n: i for i, n in enumerate(log["message_columns"])}
        wcol = {n: i for i, n in enumerate(log["wake_columns"])}
        if absent := sorted((READ_MESSAGE - col.keys()) | (READ_WAKE - wcol.keys())):
            raise ValueError(f"the log lacks {', '.join(absent)}")
        messages = [{n: m[col[n]] for n in READ_MESSAGE} for m in log["messages"]]
        rows = [{n: w[wcol[n]] for n in READ_WAKE} for w in log["wakes"]]
        # The playback's start on the log's clock, from its own field or from any row's two times.
        start = playback.get("started_ms") if isinstance(playback, dict) else None
        if start is None:
            start = next((r["at_ms"] - r["since_start_ms"] for r in messages + rows if r["since_start_ms"] is not None), None)
        if playback is None or kind != "midi_file" or start is None:
            raise ValueError("the log has no MIDI file playback, so its times cannot be laid beside the file's")
        if not log["multi_channel"]:
            raise ValueError("the synth was in single-channel mode, where panel controls leave as NRPN; this script reads CCs")
        if log.get("pot_law") not in ("table", "cc"):
            raise ValueError(f"the log's pot_law is {log.get('pot_law')!r}, not table or cc")
        self.name = playback.get("name") if isinstance(playback, dict) else playback
        self.table = log["pot_law"] == "table"
        self.opens, self.ends = log["window"]["from_ms"] - start, log["window"]["to_ms"] - start
        self.lost = {"messages": log["messages_lost"], "wakes": log["wakes_lost"]}
        self.outcomes = collections.Counter(m["outcome"] for m in messages)

        # Every CC by the control it moves, in the order they left, and every dump that left.
        self.sent, self.cc_times, self.dumps = {}, [], []
        for m in messages:
            if m["kind"] == "sysex_41h" and m["outcome"] in ("accepted", "demo"):
                self.dumps.append(m["since_start_ms"])
            if m["kind"] != "cc":
                continue
            status, cc, value = bytes.fromhex(m["bytes"])
            self.cc_times.append(m["since_start_ms"])
            lane = lane_of(status & 0x0F, cc, log["global_channel"] - 1)
            if lane is not None:
                self.sent.setdefault(lane, []).append(Message(m["since_start_ms"], value, m["outcome"]))

        # The spans whose messages are gone: before the window, where the numbers jump, and before
        # the first message kept when the jumps do not account for all that is missing.
        self.gone, missing = [(-math.inf, self.opens)], log["messages_lost"]["entries"]
        for m, after in zip(messages, messages[1:]):
            if after["number"] - m["number"] > 1:
                self.gone.append((m["since_start_ms"], after["since_start_ms"]))
                missing -= after["number"] - m["number"] - 1
        if missing > 0:
            self.gone.append((-math.inf, messages[0]["since_start_ms"] if messages else math.inf))

        # What ran before the playback's start is not this playback's.
        self.wakes = [
            Wake(r["since_start_ms"], r["since_start_ms"] - r["late_ms"], r["last_due_ms"], *(r[n] for n in COUNTS))
            for r in rows
            if r["since_start_ms"] >= 0
        ]
        self.steps = [w for w in self.wakes if w.controls > 0]
        self.connects = [m["since_start_ms"] for m in messages if m["kind"] == INQUIRY]
        # The worker counts a dump's values as carried whether the port took it or not.
        self.carried = [m["since_start_ms"] for m in messages if m["kind"] == "sysex_41h"]
        self.other_ways = sorted(self.carried + [w.at for w in self.wakes if w.staged_dropped])
        # When the wakes began that counted a merge.
        self.counted = [w.at for w in self.wakes if merge_count(w)]
        # The places in `wakes` of those that counted a value waiting in the queue.
        self.queued = [i for i, w in enumerate(self.wakes) if w.staged_replaced + w.staged_cancelled]
        # When the wakes began that made a panel hot, and those that cooled one (`heat`).
        self.hotter, self.cooler = [], []

    def judges(self, name):
        """Whether this control leaves as CCs."""
        return name[0] == "mixer" or name[1] not in POTS or not self.table

    def heat(self, lanes):
        """Find the wakes in which a control of the file crossed the value that makes a panel hot: the
        speaker saver's ceiling can have moved there."""
        for (row, cc), evs in lanes.items():
            if (least := (HOT_MIXER if row == "mixer" else HOT_PANEL).get(cc)) is None:
                continue
            times, was, end = [t for t, _ in evs], None, 0
            for w in self.steps:
                a, b = span(times, w)
                was = was if a == end else None
                # The saver judges after each step, so one value of several can be enough.
                for _, value in evs[a:b]:
                    hot = value >= least
                    if hot != was:
                        (self.hotter if hot else self.cooler).append(w.at)
                    was = hot
                end = b if a < b else end
        self.hotter.sort()
        self.cooler.sort()

    def full(self, a, b):
        """Whether as many CCs left between `a` and `b` as the budget lets out, so that one more had
        to wait."""
        left = bisect.bisect_left(self.cc_times, b) - bisect.bisect_right(self.cc_times, a)
        return left >= PER_TICK * max(1, (b - a) // GRID_MS - 1)

    def misses(self, a, b):
        """Whether messages that left between `a` and `b` are gone from the log."""
        return any(a < end and start < b for start, end in self.gone)

    def dumped(self, a, b):
        """Whether values may have reached the synth another way than by CC between `a` and `b`: a 41h
        dump went, or a wake dropped queued values."""
        return bisect.bisect_left(self.other_ways, b) > bisect.bisect_right(self.other_ways, a)

    def ran(self, a, b):
        """Whether a send step ran after `a` and before `b`, as a CC that left between shows."""
        return bisect.bisect_left(self.cc_times, b) > bisect.bisect_left(self.cc_times, a)

    def last_cc(self, at):
        """When the last CC before `at` left."""
        k = bisect.bisect_left(self.cc_times, at)
        return self.cc_times[k - 1] if k else -math.inf

    def flushed(self, at):
        """The place in `wakes` of the wake whose send step queued what the wake at `at` set, if
        that step counted a waiting value; None if it did not. A send step that was held back runs
        in a later wake; the first CC to leave shows that it has run."""
        i = bisect.bisect_left(self.queued, at, key=lambda x: self.wakes[x].at)
        if i == len(self.queued):
            return None
        k = bisect.bisect_left(self.cc_times, at)
        ran = k < len(self.cc_times) and self.cc_times[k] < self.wakes[self.queued[i]].at
        return None if ran else self.queued[i]

    def check_file(self, lanes):
        """Refuse a log with a connect among its judged moves, and a file whose steps are not the ones
        the wakes took. Returns how many wakes took none of the file's: note_automation adds steps of
        its own."""
        last = max((t for n, evs in lanes.items() if self.judges(n) for t, _ in changes(evs)[1:]), default=-math.inf)
        for t in self.connects:
            if 0 <= t <= last + SETTLE_MS:
                raise ValueError(f"the port reconnected at {t:.0f} ms, so moves cannot be judged; play it again")
        times = sorted(t for evs in lanes.values() for t, _ in evs)
        steps = sorted(set(times))
        why = "another file, another --start-s, or no channel_routing"
        found, taken = 0, 0
        for w in self.steps:
            lo, hi = span(steps, w)
            first, end = span(times, w)
            if w.controls < hi - lo or w.ccs < end - first or (w.controls == hi - lo and w.ccs > end - first):
                raise ValueError(f"the wake at {w.at:.1f} ms took {w.controls} steps with {w.ccs} values, where the file has "
                                 f"{hi - lo} with {end - first}: {why}")
            if lo > taken and steps[lo - 1] >= self.opens and not self.lost["wakes"]["entries"]:
                raise ValueError(f"the file has a step at {steps[lo - 1]} ms that no wake took: {why}")
            taken, found = hi, found + (hi > lo)
        if not found:
            raise ValueError(f"no wake in the log took a step of the file: {why}")
        return len(self.steps) - found


def span(times, wake):
    """The part of `times` that `wake` took, as (first index, end index)."""
    return bisect.bisect_left(times, wake.first - ROUNDING_MS), bisect.bisect_right(times, wake.last + ROUNDING_MS)


def within(times, a, b):
    """Whether one of the sorted `times` lies after `a` and not after `b`."""
    return bisect.bisect_right(times, b) > bisect.bisect_right(times, a)


class Run:
    """The last changes of the wakes `lo` up to `hi` of a control, newest first, all of them or those
    to one of `values`; with `every`, all the changes `lo` up to `hi`. It is walked only as far as
    someone reads: held as a list for every wake, the run of a control that sends nothing would cost
    the square of its length."""

    def __init__(self, name, lane, lo, hi, values=None, every=False):
        self.name, self.lane, self.lo, self.hi, self.values, self.every = name, lane, lo, hi, values, every

    def __iter__(self):
        for e in range(self.hi - 1, self.lo - 1, -1):
            c = e if self.every else self.lane.took[e].last
            if self.values is None or self.lane.values[c] in self.values:
                yield self.name, c


def union(runs):
    """Every change in `runs`, reading a stretch that several of them share once."""
    alike = collections.defaultdict(list)
    for r in runs:
        alike[r.name, r.values, r.every].append(r)
    for (name, values, every), some in alike.items():
        end = 0
        for r in sorted(some, key=lambda r: r.lo):
            yield from Run(name, r.lane, max(r.lo, end), r.hi, values, every)
            end = max(end, r.hi)


class Lane:
    """One control: its changes of value (number 0 is its first value), the wakes that took them
    and the messages that left."""

    def __init__(self, name, evs, log):
        self.times, self.values = [t for t, _ in evs], [v for _, v in evs]
        self.judged = log.judges(name)
        # Whether the speaker saver can hold it down.
        self.limited = name[0] == "mixer" and name[1] in VOLUMES
        self.took, end = [], 0
        for i, w in enumerate(log.steps):
            a, b = span(self.times, w)
            if a < b:
                self.took.append(Took(i, w.at, a, b - 1, a == end))
                end = b
        self.at_step = {t.step: e for e, t in enumerate(self.took)}
        # By place in `took`: the message that carried the last change taken there, and the value the
        # last CC before it had.
        self.own, self.held = {}, {}
        # Places where that value is the control's first one, for which no message left.
        self.supposed = set()
        # Places where a message had the value of the CC before it; places where a message is gone from
        # the log.
        self.again, self.hidden = set(), set()
        # Places whose message in `own` may be another cause's; places after which a message left that
        # is not the change's, so nothing waited any more; those of them where the synth did not have
        # the change's value before, so that it was lost or written over.
        self.doubt, self.settled, self.foreign = set(), set(), set()
        # The change each message that carried none came after, and when each of them left.
        self.extra = []
        # Spans in which this control's state is not known, since something is gone from the log.
        self.vague = []
        if self.judged:
            self._match(log, log.sent.get(name, []))
        # Per change: the newest one up to it that is known to have changed the live value.
        self.root = []
        for c in range(len(self.values)):
            self.root.append(c if c == 0 or self.changed(c) else self.root[-1])
        # Per place: where the wakes in a row before it that no message carried start (the place
        # itself with none), and the newest place before it that left the control at its value.
        self.start, self.same, self.inner, newest = [], [], [], {}
        for e, t in enumerate(self.took):
            self.start.append(self.start[e - 1] if self.waits(e) else e)
            self.same.append(newest.get(self.values[t.last], -1))
            # Whether a change before the last one can have been back where the control was before the
            # ones that waited.
            held, base = self.held.get(e), self.start[e] - 1
            self.inner.append(not t.known or held is None or any(v == held or newest.get(v, -2) >= base for v in self.values[t.first:t.last]))
            newest[self.values[t.last]] = e
        for e, t in enumerate(self.took):
            before = self.took[e - 1].at if e else 0
            if not t.known or log.misses(before, t.at):
                # Until the next message, or for a pot the next dump, shows where it stands.
                shown = [m.at for p, m in self.own.items() if p >= e] if self.judged else [d for d in log.dumps if d > t.at]
                self.vague.append((before, min(shown, default=math.inf)))

    def may_be(self, value, live):
        """Whether the control can stand at `live` once it is set to `value`: None is not known, and
        the speaker saver holds a volume under a ceiling."""
        return live is None or value == live or self.limited and value > live and live in CAPS

    def waits(self, e):
        """Whether the change before place `e` is known and may still have waited there: no message
        of this control left after it."""
        return self.took[e].known and e > 0 and e - 1 not in self.own and e - 1 not in self.settled

    def waiting(self, name, e, values=None):
        """The last changes of the wakes in a row before place `e` that no message carried. Under a
        ceiling, all their changes: the last one may not have changed anything."""
        if self.limited and self.start[e] < e:
            return Run(name, self, self.took[self.start[e]].first, self.took[e - 1].last + 1, values, every=True)
        return Run(name, self, self.start[e], e, values)

    def had(self, e):
        """The value the synth had before place `e`; None when it is not known, or only supposed."""
        return None if e in self.supposed else self.held.get(e)

    def changed(self, c):
        """Whether change `c` moved the live value whatever the saver's ceiling: two values that can
        both stand at a ceiling may be one."""
        return not self.limited or min(self.values[c - 1], self.values[c]) < CAPS[0]

    def alike(self, value):
        """The values that can leave the control where `value` does: under a ceiling, all over it."""
        return OVER if self.limited and value >= CAPS[0] else frozenset([value])

    def tail(self, name, e, least=0):
        """The changes one of which left the control where it stood after place `e`: the last one
        taken there and, under a ceiling, those before it that it may not have changed, from change
        `least` on."""
        last = self.took[e].last
        return Run(name, self, max(self.root[last], self.took[self.start[e]].first, least), last + 1, every=True)

    def waited(self, name, e):
        """The changes one of which set the value that waited before place `e`: the last ones, and an
        older one to the same value, which goes on waiting when a later one is put back at it."""
        value = self.values[self.took[e - 1].last]
        return self.tail(name, e - 1), self.waiting(name, e - 1, self.alike(value))

    def pending(self, log, name, w):
        """The changes one of which a send step may first have found at the wake `w`, which took none of
        this control, the last one first; None with none."""
        e = self.place(w.at)
        if e < 0 or not self.judged or self.unsent(name, w.at) is None or w.controls and log.ran(self.took[e].at, w.at):
            return None
        if self.limited:
            return Run(name, self, self.took[self.start[e]].first, self.took[e].last + 1, every=True)
        return Run(name, self, self.start[e], e + 1)

    def dumped(self, log, e, until):
        """Whether a dump, which holds every control, left before `until` and after the first of the
        changes that waited before place `e`; with none waiting, after the wake of `e`."""
        return log.dumped(self.took[self.start[e]].at, until)

    def turned(self, log, a, b):
        """Whether the saver's ceiling can have come down on this control after `a` and by `b`."""
        return self.limited and within(log.hotter, a, b)

    def lowered(self, log, e, at):
        """Whether the value that waited before place `e` can be one the saver set by `at`: its ceiling
        came down in the wake of the last change that left, or in any since."""
        return self.turned(log, math.nextafter(self.took[max(self.start[e] - 1, 0)].at, -math.inf), at)

    def place(self, at):
        """The last place whose wake began by `at`, -1 before the first."""
        return bisect.bisect_right(self.took, at, key=lambda t: t.at) - 1

    def taken_before(self, at):
        """When the last wake before `at` that took a change of this control began."""
        e = bisect.bisect_left(self.took, at, key=lambda t: t.at) - 1
        return self.took[e].at if e >= 0 else -math.inf

    def gone(self, log, e):
        """Whether the last change taken at place `e`, which no message carried, is known not to have
        waited any more when the next one was taken: that one would have replaced it or put it back,
        and no wake counts either up to the first CC after it, which shows that a send step ran."""
        if self.limited or not self.judged or e + 1 >= len(self.took) or e in self.own or e in self.settled or e in self.again:
            return False
        t, after = self.took[e], self.took[e + 1]
        w, k = log.steps[t.step], bisect.bisect_left(log.cc_times, after.at)
        return (
            after.known and k < len(log.cc_times) and not w.staged_replaced + w.staged_cancelled
            and not within(log.counted, t.at, log.cc_times[k]) and not log.dumped(t.at, after.at)
            and not log.misses(t.at, after.at) and not log.lost["wakes"]["entries"]
        )

    def taken_at(self, c):
        """When the wake that took change `c` began; its due time when the log has no such wake."""
        e = bisect.bisect_right(self.took, c, key=lambda t: t.first) - 1
        return self.took[e].at if e >= 0 and c <= self.took[e].last else self.times[c]

    def unsent(self, name, at):
        """The changes one of which may have waited in this control when the wake at `at` began, taken
        by an earlier one, but for the last one when a message carried it later; None when nothing
        waited."""
        e = self.place(at)
        if e >= 0 and self.took[e].at == at:
            e -= 1
        if e < 0 or not self.judged or e in self.own and self.own[e].at < at:
            return None
        run = self.tail(name, e)
        run.hi -= e in self.own
        return run

    def _doubtful(self, log, e, m, held, over, since):
        """None when message `m` cannot be the one of the last change taken at place `e`, else
        whether it may be another cause's. `held` is the value of the CC before it, which left at
        `since`; `over` says the control's first value may stand under the saver's ceiling."""
        value, t = self.values[self.took[e].last], self.took[e].at
        late = m.at - t > SETTLE_MS and not log.full(t, m.at)
        if m.value == value:
            return late
        if not self.may_be(value, m.value):
            return None
        if held is None:
            return late or over
        if not self.may_be(value, held):
            return late
        # The synth had what the ceiling makes of this value, so nothing waited unless the ceiling had
        # moved by the time the wake was done. One that comes down later sends the volume by itself;
        # one that goes up does not.
        down = m.value < held
        before = within(log.hotter if down else log.cooler, since, t)
        after = down and within(log.hotter, t, m.at)
        if not before and (after or late):
            return None
        return late or after or not before

    def _match(self, log, sent):
        """Give each message to the newest change taken when it left: the worker sends a control's
        value as it stands, so an older one cannot leave any more."""
        held, supposed, over, since = None, False, False, -math.inf
        k = bisect.bisect_left(sent, self.took[0].at, key=lambda m: m.at) if self.took else len(sent)
        for e, t in enumerate(self.took):
            after = self.took[e + 1] if e + 1 < len(self.took) else None
            dump = log.carried[bisect.bisect_left(log.carried, t.at) - 1] if log.carried and log.carried[0] < t.at else -math.inf
            if e and dump > max(since, self.took[e - 1].at):
                # The synth has had the last change from the dump, so a step back to the value of the
                # CC before it leaves as a message. Under a ceiling the dump had another value.
                value = self.values[self.took[e - 1].last]
                over = self.limited and value >= CAPS[0]
                held, supposed, since = None if over else value, False, dump
            if not t.known or (e and log.misses(self.took[e - 1].at, t.at)):
                held = None
            self.held[e] = held
            if supposed:
                self.supposed.add(e)
            # From the first change whose wake is lost on, no message can be placed.
            unknown = self.times[t.last + 1] if after and not after.known else math.inf
            while k < len(sent) and (after is None or sent[k].at < after.at):
                m = sent[k]
                k += 1
                if m.at >= unknown:
                    continue
                if e in self.own or e in self.settled:
                    self.extra.append(t.last)
                elif log.misses(t.at, m.at):
                    self.hidden.add(e)
                elif m.value == held:
                    # The worker does not send a value twice, unless it waited when a dump carried it,
                    # and the first value may not have been the synth's.
                    self.extra.append(t.last)
                    self.again.add(e)
                elif (doubt := self._doubtful(log, e, m, held, over, since)) is None:
                    self.extra.append(t.last)
                    self.settled.add(e)
                    if held is None or not self.may_be(self.values[t.last], held):
                        self.foreign.add(e)
                else:
                    self.own[e] = m
                    if doubt:
                        self.doubt.add(e)
                held, supposed, over, since = m.value, False, False, m.at
            if e == 0 and t.last == 0 and held is None:
                # The first value came alone and nothing left for it, so the synth had it, or it
                # still waits. A volume over a ceiling may stand at the ceiling instead.
                over = self.limited and self.values[0] > CAPS[0]
                held, supposed = None if over else self.values[0], True


class Pool:
    """One merge count of one wake, and the changes it may count. The log names no control, so a
    change is known to have merged only when the count covers every change that can be in it."""

    def __init__(self, count, certain, clear):
        # `clear`: no control's state is unknown there, so the claims below are all there can be.
        self.certain, self.clear = certain, clear
        self.short = count < len(certain)
        self.left = count - len(certain)
        # (a change or None, lists or runs of changes of which one waited in the queue, whether a full
        # count proves it)
        self.claims = []


def pools(log, lanes):
    """Every merge count of the log with the changes it may count."""
    out = []
    spans = [s for lane in lanes.values() for s in lane.vague]

    def clear(w):
        return not any(start <= w.at <= end for start, end in spans)

    def turned_down(w, since=-math.inf):
        """The volumes the speaker saver may have turned down between the wake before `w` that took
        one of their changes, or `since`, and `w`, as claims that prove nothing: it may have written
        over a change that waited, and its own value then waits like one, for a change that `w` took
        to put back."""
        for n, lane in lanes.items():
            if lane.turned(log, max(since, lane.taken_before(w.at)), w.at):
                yield None, [c for at in (w.at, math.nextafter(w.at, math.inf)) if (c := lane.unsent(n, at))], False

    # Values that timed steps replaced or put back, counted in the wake that took those steps, or in a
    # later one whose send step ran first.
    i = -1
    for w in log.wakes:
        i += w.controls > 0
        if not w.controls and not w.replaced + w.cancelled:
            continue
        replaced, some_replaced, cancelled, some_cancelled = [], [], [], []
        # Whether the log leaves open which of the two counts a change is in.
        either = False
        for n, lane in lanes.items():
            e = lane.at_step.get(i) if w.controls else None
            if e is None:
                late = lane.pending(log, n, w)
                if late:
                    # The send step that ran here first found another value than the last step set, or
                    # one the synth has. What a dump had carried by then is in neither count.
                    sure = not log.dumped(lane.taken_before(w.at), w.at)
                    some_replaced.append((None, (late,), sure))
                    some_cancelled.append((None, (lane.unsent(n, w.at),), sure))
                continue
            _, _, a, b, known = lane.took[e]
            held, own, value = lane.had(e), lane.own.get(e), lane.values[b]
            waited = (n, lane.took[e - 1].last) if lane.waits(e) else None
            if waited:
                some_replaced.append((None, lane.waited(n, e), not log.dumped(lane.took[e - 1].at, w.at) and not lane.lowered(log, e, w.at)))
                if lane.start[e] < e - 1 and not log.ran(lane.took[e - 1].at, w.at):
                    # One in the queue and one after it, both here when the control goes to a dump.
                    some_replaced.append((None, (lane.waiting(n, e - 1),), True))
            if a < b:
                sure_from = known and a > 0
                if sure_from and not lane.limited and not (waited and lane.inner[e]):
                    # `OutputScheduler::step`: a value replaces the one before it, and one that is back
                    # where the control was before those is put back, so the next starts afresh.
                    before, last = lane.values[a - 1], None
                    for c in range(a, b + 1):
                        if last is None:
                            before, last = lane.values[c - 1], c
                            continue
                        replaced.append((n, last))
                        last = c
                        if lane.values[c] == before:
                            last = None
                            if c < b:
                                cancelled.append((n, c))
                else:
                    either = True
                    real = [c for c in range(a, b + 1) if lane.changed(c) and (c > a or sure_from)]
                    for c in range(a, b):
                        if real and c in real and c < real[-1]:
                            replaced.append((n, c))
                        else:
                            # It counts only if it changed the live value, which may have been this.
                            some_replaced.append(((n, c), (), True))
            if lane.limited and own is None and within(log.hotter, math.nextafter(w.at, -math.inf), w.at):
                # Turned down in this same wake, perhaps to where it was.
                some_cancelled.append(((n, b), (), False))
            if a == b and not waited:
                if b == 0 and own is None:
                    # A preset's value waited, and the file's first one is what the synth has.
                    some_cancelled.append(((n, 0), (), True))
                elif own is None and lane.may_be(value, held):
                    # A knob turned by hand had moved the control, and this change put it back.
                    some_cancelled.append(((n, b), (), False))
                continue
            older = lane.start[e] < e
            turned = lane.lowered(log, e, w.at)
            if own is None:
                if known and not waited and value == held and not turned and lane.changed(b) or known and b > 0 and lane.gone(log, e):
                    cancelled.append((n, b))
                elif lane.may_be(value, held) or turned and value >= CAPS[0] or older and (lane.limited or lane.same[e] >= lane.start[e]):
                    # Back at the value the synth has, at the saver's own, or at one that waited.
                    doubt = turned or older and lane.dumped(log, e, w.at)
                    some_cancelled.append(((n, b), (lane.waiting(n, e),) if doubt else (), not doubt))
            elif held is None or e in lane.doubt or own.value != value and (older or value == held or not lane.limited):
                # The message may be the saver's, or a knob turned by hand, after this change was put
                # back.
                some_cancelled.append(((n, b), (lane.waiting(n, e),), False))
            elif own.value == value and (same := [c for c in lane.waiting(n, e) if lane.may_be(lane.values[c[1]], value)]):
                # Back at a value that still waited: the message is this change's, not that one's.
                some_cancelled.append((None, (same,), all(lane.values[c] == value for _, c in same)))
        # The saver judges after each step, and each time it turns a volume down can count here, as a
        # value written over and as one put back: the log does not say.
        by_saver = [(None, (), False)] * (bisect.bisect_right(log.hotter, w.at) - bisect.bisect_left(log.hotter, w.at))
        by_saver = by_saver * sum(lane.limited for lane in lanes.values())
        # One of an earlier wake counts here only if no send step has queued it since.
        by_saver += turned_down(w, log.last_cc(w.at))
        counts = [(w.replaced, replaced, some_replaced), (w.cancelled, cancelled, some_cancelled)]
        if either:
            counts = [tuple(x + y for x, y in zip(*counts))]
        for count, certain, claims in counts:
            out.append(Pool(count, certain, clear(w)))
            out[-1].claims = claims + by_saver
    # Values that waited in the queue, counted in the wake whose send step found them there.
    queued = collections.defaultdict(lambda: collections.defaultdict(list))
    for n, lane in lanes.items():
        for e, t in enumerate(lane.took):
            if lane.judged and lane.waits(e) and (x := log.flushed(t.at)) is not None:
                queued[x][n].append(e)
    for x in log.queued:
        w, by_lane = log.wakes[x], queued.get(x, {})
        replaced, cancelled = Pool(w.staged_replaced, [], clear(w)), Pool(w.staged_cancelled, [], clear(w))
        for n, places in by_lane.items():
            lane, e = lanes[n], places[-1]
            values = frozenset().union(*(lane.alike(lane.values[lane.took[p - 1].last]) for p in places))
            waited = (*(lane.tail(n, p - 1) for p in places), lane.waiting(n, places[0] - 1, values))
            # A ceiling that comes down puts its own value in the queue, as a timed step's. What a dump
            # had carried is no move any more: it is in staged_untimed when it never leaves.
            before, start = lane.took[places[0] - 1].at, lane.took[places[0]].at
            sure = not lane.lowered(log, places[0], w.at) and not log.dumped(before, start) and not log.misses(start, w.at)
            replaced.claims.append((None, waited, sure))
            last = lane.took[e].last
            left = lane.own[e].at if e in lane.own else math.inf
            if left > w.at and lane.may_be(lane.values[last], lane.had(e)):
                # With a message later on, that one may be the saver's or a hand's. Two values over the
                # ceiling are one, so an older change since the last send step may have put it back.
                back = lane.tail(n, e, lane.took[places[0]].first)
                one = back.lo == last
                cancelled.claims.append(((n, last) if one else None, waited if one else (*waited, back), sure and left == math.inf))
        by_saver = list(turned_down(w))
        for p in (replaced, cancelled):
            p.claims += by_saver
            if p.left > len(p.claims):
                # More was written over than the file's moves account for: a preset or a knob may have
                # taken the place of any value that never left.
                p.claims += [(None, (c,), False) for n, lane in lanes.items() if (c := lane.unsent(n, w.at))]
        out += [replaced, cancelled]
    return out


def merges(counts):
    """The changes that the counts prove merged, and those that some count leaves open."""
    proved = {c: p for p in counts if not p.short for c in p.certain}

    def standing(p):
        """The claims on `p` that no other pool has settled, with up to two of the changes still open
        in each that can prove something."""
        for change, waited, sure in p.claims:
            if proved.get(change, p) is not p:
                continue
            still = []
            for c in itertools.chain(*waited) if sure else ():
                if proved.get(c, p) is p and c not in still:
                    still.append(c)
                    if len(still) == 2:
                        break
            if still or not waited or not sure:
                yield change, waited, sure, still

    again = True
    while again:
        again = False
        for p in counts:
            claims = list(standing(p))
            if p.left <= 0 or not p.clear or len(claims) != p.left:
                continue
            for change, _, sure, still in claims:
                for c in [change] * (change is not None) + still * (len(still) == 1):
                    if sure and c not in proved:
                        proved[c], again = p, True
    open_, runs = set(), []
    for p in counts:
        if p.short:
            open_.update(p.certain)
        if p.short or p.left > 0:
            claims = list(standing(p))
            # Fewer claims left than merges counted: one was given to another count too soon.
            for change, waited, *_ in p.claims if len(claims) < p.left else claims:
                open_.add(change)
                for part in waited:
                    if isinstance(part, Run):
                        runs.append(part)
                    else:
                        open_.update(part)
    open_.update(union(runs))
    return proved.keys(), open_ - proved.keys()


def settle(log, lanes):
    """What became of each change: {control: (its Lane, a fate a change, {change: hand-off time})}."""
    log.heat(lanes)
    lanes = {n: Lane(n, evs, log) for n, evs in lanes.items()}
    merged, open_ = merges(pools(log, lanes))
    out = {}
    for n, lane in lanes.items():
        fates, hand = ["not_in_log"] * len(lane.times), {}
        for e, t in enumerate(lane.took):
            for c in range(t.first, t.last + 1):
                fates[c] = "merged" if (n, c) in merged else "cannot_tell" if (n, c) in open_ else "no_message"
            b, after = t.last, lane.took[e + 1] if e + 1 < len(lane.took) else None
            own, vague = lane.own.get(e), any(start <= t.at <= end for start, end in lane.vague)
            back = lane.same[e] >= lane.start[e]
            if own is None and e in lane.again and (back or fates[b] == "no_message") and (t.first < b or lane.waits(e)):
                # A message with the value the last CC had, after a change to another value that left
                # no message. If the synth got that one some other way (a dump, a knob of its own),
                # or did not have the control's first value, the message is this change's. One that
                # waited at this value may leave in it too.
                fates[b] = "cannot_tell"
            if own:
                # A value the synth may have had from an earlier change, or another one than asked for.
                other = own.value != lane.values[b] or any(lane.may_be(lane.values[c], own.value) for _, c in lane.waiting(n, e))
                if e in lane.doubt or log.dumped(t.at, own.at) or vague and (other or not t.known or t.first < b or lane.waits(e)):
                    # It left long after the move or may be the saver's; or a dump had the value first;
                    # or what the synth had is gone from the log.
                    fates[b] = "cannot_tell"
                if fates[b] != "cannot_tell":
                    fates[b] = "refused" if own.outcome not in ("accepted", "demo") else "demo" if own.outcome == "demo" else "sent"
                    if fates[b] == "sent" and own.value != lane.values[b]:
                        fates[b] = "sent_other"
                    hand[b] = own.at
            elif fates[b] != "merged" and (
                e in lane.hidden
                or log.misses(t.at, after.at if after else log.ends)
                or (after is not None and not after.known)
                or (after is None and log.ends - t.at < SETTLE_MS)
            ):
                fates[b] = "not_in_log"
            elif (vague or e in lane.foreign) and fates[b] == "no_message":
                # With a message of another value after it, something else took its place, before or
                # after the move was lost.
                fates[b] = "cannot_tell"
        out[n] = (lane, fates, hand)
    return out


def dumps_for(log, lane, a, b):
    """The 41h dumps that can have carried changes `a` to `b`: those from the wake that took the first
    one up to the first dump after the wake that took the last, unless the control moved again or the
    settle span ran out before that one. With it, what to say when that dump is missing."""
    start, last = lane.taken_at(a), lane.taken_at(b)
    after = lane.taken_at(b + 1) if b + 1 < len(lane.times) else math.inf
    i, k = bisect.bisect_left(log.dumps, start), bisect.bisect_right(log.dumps, last)
    if k < len(log.dumps) and log.dumps[k] < after:
        if log.dumps[k] - last <= SETTLE_MS:
            return k - i + 1, None
        return k - i, f"the next one {log.dumps[k] - lane.times[b]:.1f} ms after the last move"
    if log.misses(last, min(after, last + SETTLE_MS)):
        return k - i, "messages after the last move are gone from the log"
    if after == math.inf:
        early = log.ends - last < SETTLE_MS
        return k - i, "none after the last move" + (", but the log was read too early to tell" if early else "")
    return k - i, None


def compare(log, ccs, start_s=0.0, min_moves=MIN_MOVES):
    """The rows, one a block and one a control's rest, and what else has to be said of the log."""
    log, lanes = Log(log), played(ccs, start_s)
    if not any(len(changes(evs)) > 1 for evs in lanes.values()):
        raise ValueError("the file moves no control")
    other_steps = log.check_file(lanes)
    rows = []
    # What the wakes that took steps, and the others, counted up to each of them: a file of many
    # short blocks would cost its square if every row read every wake.
    others = [w for w in log.wakes if not w.controls]
    sums = [list(itertools.accumulate((f(w) for w in some), initial=0)) for some, f in (
        (log.steps, lambda w: w.controls), (log.steps, merge_count), (others, merge_count))]
    for name, (lane, fates, hand) in sorted(settle(log, {n: changes(evs) for n, evs in lanes.items()}).items()):
        # The moves: every change but the first value.
        times = lane.times[1:]
        # A message that came after the first value and before any move goes with the first move.
        extra = collections.Counter(max(k - 1, 0) for k in lane.extra)
        runs, rest = blocks(times, min_moves)
        for ks, step in [(range(a, b), step) for a, b, step in runs] + ([(rest, None)] if rest else []):
            here = collections.Counter(fates[k + 1] for k in ks)
            late = [hand[k + 1] - times[k] for k in ks if fates[k + 1] in ("sent", "sent_other", "demo")]
            first, last = times[ks[0]], times[ks[-1]]
            lo = bisect.bisect_left(log.steps, first - ROUNDING_MS, key=lambda w: w.last)
            hi = max(lo, bisect.bisect_right(log.steps, last + ROUNDING_MS, key=lambda w: w.first))
            o_lo, o_hi = (bisect.bisect_left(others, t, key=lambda w: w.at) for t in (first, last + GRID_MS))
            dumps, missing = dumps_for(log, lane, ks[0] + 1, ks[-1] + 1)
            rows.append({
                "control": name,
                "every_ms": step,
                "from_ms": first,
                "to_ms": last,
                "planned": len(ks),
                "judged": lane.judged,
                **{f: here[f] for f in FATES},
                "extra": sum(extra[k] for k in ks),
                "late_ms": [share(late, 50), share(late, 95), max(late, default=None)],
                "dumps": dumps,
                "dump_missing": missing,
                "worker_steps": sums[0][hi] - sums[0][lo],
                "worker_merged": sums[1][hi] - sums[1][lo] + sums[2][o_hi] - sums[2][o_lo],
            })
    return rows, {"name": log.name, "lost": log.lost, "outcomes": log.outcomes, "other_steps": other_steps}


def merge_count(w):
    """Values a wake counted as replaced or cancelled, in the queue too. Not staged_dropped or
    staged_untimed: nothing took a move's place there."""
    return w.replaced + w.cancelled + w.staged_replaced + w.staged_cancelled


def report(rows, about):
    out = [] if about["name"] is None else [f"played: {about['name']}"]
    if demo := about["outcomes"]["demo"]:
        out.append(f"DEMO SYNTH: the app's stand-in took {demo} of {sum(about['outcomes'].values())} messages. None of those left the app, "
                   "so they do not show what a real synth would be sent.")
    out.append(f"{'control':<12} {'every ms':>8} {'from ms':>8} {'to ms':>8} {'planned':>7} {'sent':>6} {'other value':>11} {'merged':>6} "
               f"{'no message':>10} {'extra':>5} {'late ms: mid':>12} {'95%':>7} {'worst':>7}   worker")
    for r in rows:
        name = f"{r['control'][0]} {r['control'][1]}"
        every = "rest" if r["every_ms"] is None else str(r["every_ms"])
        place = f"{name:<12} {every:>8} {r['from_ms']:>8} {r['to_ms']:>8} {r['planned']:>7}"
        worker = f"{r['worker_steps']} steps, values merged: {r['worker_merged']}"
        if not r["judged"]:
            missing = f" ({r['dump_missing']})" if r["dump_missing"] else ""
            out.append(f"{place}   by dump, not judged: {r['dumps']} 41h dumps left{missing}   {worker}")
            continue
        num = ["-" if x is None else f"{x:.2f}" for x in r["late_ms"]]
        notes = [f"{r[f]} {what}" for f, what in (
            ("refused", "refused by the port or with no port open"),
            ("demo", "taken by the demo synth"),
            ("cannot_tell", "where the log cannot tell whether they left or merged"),
            ("not_in_log", "moves not in the log"),
        ) if r[f]]
        if r["no_message"] and r["dumps"]:
            notes.append(f"{r['dumps']} 41h dumps left meanwhile and may have carried moves with no message")
        out.append(f"{place} {r['sent']:>6} {r['sent_other']:>11} {r['merged']:>6} {r['no_message']:>10} "
                   f"{r['extra']:>5} {num[0]:>12} {num[1]:>7} {num[2]:>7}   {'; '.join([worker, *notes])}")
    for what, l in about["lost"].items():
        if l["entries"]:
            out.append(f"the log lost {'' if l['exact'] else 'up to '}{l['entries']} {what} before it was read")
    if about["other_steps"]:
        out.append(f"{about['other_steps']} wakes took steps that are not in the file: note_automation, or another file")
    return "\n".join(out)


def main(argv):
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("log")
    p.add_argument("mid")
    p.add_argument("--start-s", type=float, default=0.0)
    p.add_argument("--min-moves", type=int, default=MIN_MOVES)
    a = p.parse_args(argv)
    if a.min_moves < 3:
        p.error("--min-moves is at least 3: two moves have one spacing, which is always even")
    try:
        with open(a.log) as f:
            log = json.load(f)
        with open(a.mid, "rb") as f:
            ccs = smf_ccs(f.read())
        print(report(*compare(log, ccs, a.start_s, a.min_moves)))
    except (OSError, ValueError, IndexError) as e:
        sys.exit(f"send_log.py: {e}")
    except KeyError as e:
        sys.exit(f"send_log.py: the log lacks {e}")


if __name__ == "__main__":
    main(sys.argv[1:])
