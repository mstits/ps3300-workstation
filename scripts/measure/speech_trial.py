"""Screen one CENTER change on four direct returns, in A B B A order.

Offline only. Use four trusted local replay_voice reports and the recordings
they name. The decision screens this phrase for a separate blind word test.
No controller audio is played, saved or sent anywhere.
"""
import argparse
from dataclasses import dataclass
import hashlib
import json
import math
import re
from pathlib import Path

import numpy as np

import speech_return as sr
from wake_probe import late_trace_reads, note_rows, policy_skips, previous_work_fields
from word_check import capture, check


@dataclass(frozen=True)
class Take:
    source: str
    sample: str
    start: int
    policy: dict
    gain: float
    device: str
    file: Path


@dataclass(frozen=True)
class Score:
    eligible: int
    common: int
    hits: int
    fifth: float
    sixth: float
    pitch: int
    middle: int
    upper: int
    bright: int
    estoi: float


def change(a, b):
    """Only the top-level display name and description may differ freely."""
    def walk(x, y, path):
        check(type(x) is type(y), "Policy field type changed")
        if isinstance(x, dict):
            check(x.keys() == y.keys(), "Policy keys changed")
            for k in x:
                if path or k not in ("name", "description"):
                    yield from walk(x[k], y[k], path + [k])
        elif isinstance(x, list):
            check(len(x) == len(y), "Policy list length changed")
            for i, (u, v) in enumerate(zip(x, y)):
                yield from walk(u, v, path + [str(i)])
        elif x != y:
            yield ".".join(path), x, y

    differences = list(walk(a, b, []))
    check(len(differences) == 1, "Expected one changed policy parameter")
    return differences[0]


def probe(name):
    return json.loads((Path(__file__).with_name("probes") / (name + ".json")).read_text())


def validate(takes, *, linked=False):
    a, b, c, d = takes
    check(all(x.start < y.start for x, y in zip(takes, takes[1:])), "Expected chronological A B B A")
    check(len({t.sample for t in takes}) == 4, "Duplicate synth audio")
    check(len({(t.source, t.device, t.gain) for t in takes}) == 1, "Source, input or sensitivity changed")
    check(a.policy == d.policy and b.policy == c.policy, "Expected the same A and B policies twice")
    if linked:
        check(a.policy == probe("quick-speech") and b.policy == probe("linked-center"),
              "Expected the reviewed Quick and linked CENTER files")
        # Compare outside the three rules independently of the probe filenames.
        expected = dict(a.policy, name=b.policy["name"], description=b.policy["description"])
        ids = ["r2_1", "r2_2", "r2_3"]
        replaced = [r["id"] for r, t in zip(a.policy["rules"], b.policy["rules"], strict=True) if r != t]
        check(replaced == ids and dict(expected, rules=b.policy["rules"]) == b.policy
              and all(r["id"] == t["id"] and r["target"] == t["target"]
                      for r, t in zip(expected["rules"], b.policy["rules"])), "Unexpected change outside CENTER")
        return " + ".join(ids), a.policy["name"], b.policy["name"]
    return change(a.policy, b.policy)


def _clock_anchors(log):
    clock = log.get("clock")
    anchors = clock.get("anchors") if isinstance(clock, dict) else None
    check(isinstance(anchors, list) and len(anchors) == 2 and all(
        isinstance(a, dict) and _number(a.get("log_ms")) and _number(a.get("unix_ms")) for a in anchors),
        "Missing send log clock anchors")
    return anchors


def wire_evidence(report, path):
    """Reject a different take's log even if it played the same notes."""
    job = json.loads(report.read_text())["job"]
    log = json.loads(path.read_text())
    anchors = _clock_anchors(log)
    # As in send_log_file.rs, anchor to the read end of this log. Job
    # start is in whole Unix seconds and elapsed time rounds to 0.1 s.
    anchor = anchors[-1]
    epoch = anchor["unix_ms"] - anchor["log_ms"]
    lower = job["started_unix_s"] * 1000
    duration = job["elapsed_s"] * 1000 + 50
    columns = log.get("message_columns")
    check(isinstance(columns, list) and columns.count("at_ms") == columns.count("kind") == 1
          and isinstance(log.get("messages"), list) and all(
              isinstance(row, list) and len(row) == len(columns) for row in log["messages"]),
          "Malformed send log rows")
    at, kind = columns.index("at_ms"), columns.index("kind")
    check(all(_number(row[at]) for row in log["messages"]), "Invalid port time")
    notes = [epoch + row[at] for row in log["messages"] if row[kind] in ("note_on", "note_off")]
    check(notes and lower <= min(notes) and max(notes) < lower + 1000 + duration
          and max(notes) - min(notes) <= duration, "Note log outside replay job time")
    return job["result"]["content"], log


def check_wire(run, log, *, linked=False):
    """Require one isolated performance per send log. Acceptance is host evidence only."""
    check(log["format"] == "ps3300 send log 2" and not log["demo"] and log["multi_channel"]
          and log["messages_lost"] == {"entries": 0, "exact": True}
          and not log["refused"] and not log["no_port"], "Incomplete or simulated port evidence")
    trace = run["note_trace"]
    check(not trace["dropped_starts"], "Truncated start decisions")
    panels = ["LEFT", "CENTER", "RIGHT"]
    planned = [(panels.index(s["panel"]), s["note"], s["velocity"]) for s in trace["start_decisions"]]
    check(len(planned) == run["notes"]["started"] > 0, "Missing starts")
    held, starts, changes = set(), [], []
    for row in log["messages"]:
        m = dict(zip(log["message_columns"], row, strict=True))
        check(m["outcome"] == "accepted", "Unconfirmed send")
        if m["kind"] not in ("note_on", "note_off", "cc"):
            continue
        status, key, value = bytes.fromhex(m["bytes"])
        channel = status & 15
        note = channel, key
        if m["kind"] == "note_on":
            check(note not in held and value > 0, "Duplicate note")
            held.add(note)
            starts.append((channel, key, value))
        elif m["kind"] == "note_off":
            check(note in held, "Unowned release")
            held.remove(note)
        elif linked and held and channel == 1 and 51 <= key <= 53:
            changes.append((m["at_ms"], key, value))
    check(not held and sorted(starts) == sorted(planned), "Missing release or unexpected note")
    for channel in range(3):
        check([a for a in starts if a[0] == channel] == [a for a in planned if a[0] == channel],
              "Panel start order changed")
    if not linked:
        return []
    # Check actual grouping, including the third control on entry. Do not
    # count the partial state between two CCs as another vowel.
    groups = []
    for t, cc, value in changes:
        if not groups or t - groups[-1][0] > 5:
            groups.append((t, {}))
        check(cc not in groups[-1][1], "Ambiguous CENTER change")
        groups[-1][1][cc] = value
    positions = []
    for _, fields in groups:
        check(set(fields) == ({52, 53} if positions else {51, 52, 53}), "Incomplete CENTER pair")
        triple = fields.get(51, 72), fields[52], fields[53]
        check(triple in ((72, 74, 89), (72, 77, 84), (72, 82, 82)), "Unmeasured CENTER position")
        positions.append(triple)
    check(len(set(positions)) > 1, "No CENTER movement confirmed")
    # A wholly absent pair leaves no partial group. For this frozen map
    # CC51 parks once and both other CCs move at every transition.
    # An unchanged first value is inconclusive under the same entry rule.
    for i, final in enumerate(positions[-1], 1):
        rules = [r for r in run.get("rules", []) if r["id"] == f"r2_{i}"]
        check(len(rules) == 1 and len(rules[0]["outputs"]) == 1,
              f"Missing or ambiguous CENTER resonator {i} decision report")
        out = rules[0]["outputs"][0]
        check(out["output"] == f"P2 reso_{i}" and out["last_cc"] == final
              and out["ccs_sent"] == (1 if i == 1 else len(positions)),
              f"CENTER resonator {i} count or final value differs from the port log")
    return positions


def _number(value):
    return type(value) in (float, int) and math.isfinite(value) and value >= 0


def _count(value):
    return type(value) is int and value >= 0


def _grid_messages(log):
    """Use numbered, complete v2 logs for grid windows. Check every row, even outside them."""
    columns = log.get("message_columns")
    check(isinstance(columns, list) and all(isinstance(k, str) for k in columns)
          and len(columns) == len(set(columns))
          and {"number", "at_ms", "kind", "bytes", "length", "outcome"} <= set(columns),
          "Missing or ambiguous send log columns")
    for loss in ("messages_lost", "wakes_lost"):
        lost = log.get(loss)
        check(isinstance(lost, dict) and lost.get("exact") is True
              and _count(lost.get("entries")) and lost["entries"] == 0, f"Incomplete send log: {loss}")
    anchors = _clock_anchors(log)
    window = log.get("window")
    check(isinstance(window, dict) and _number(window.get("from_ms")) and _number(window.get("to_ms"))
        and window["from_ms"] < window["to_ms"] == anchors[1]["log_ms"]
        and anchors[0]["log_ms"] == 0, "Missing or inconsistent clock anchors")
    # Same wall-clock adjustment limit as send_log.rs's two-anchor regression.
    # The binning itself uses only the engine's monotonic send clock.
    check(abs(anchors[1]["unix_ms"] - anchors[0]["unix_ms"] - window["to_ms"]) < 50,
          "Send log clock anchors disagree")
    bounds = tuple(round(window[k] * 1000) for k in ("from_ms", "to_ms"))
    kinds = {0x80: "note_off", 0x90: "note_on", 0xb0: "cc", 0xc0: "program_change"}
    entries, counts = [], {}
    check(log.get("multi_channel") is True, "Expected multi-channel port evidence")
    playback = log.get("playback_start")
    check(playback is None or isinstance(playback, dict) and _number(playback.get("started_ms")),
          "Invalid playback clock")
    end = 0
    check(isinstance(log.get("messages"), list), "Missing send log messages")
    for row in log["messages"]:
        check(isinstance(row, list) and len(row) == len(columns), "Malformed send log row")
        m = dict(zip(columns, row, strict=True))
        n, kind, raw, length = m["number"], m["kind"], m["bytes"], m["length"]
        check(_count(n) and (not entries or n == entries[-1]["number"] + 1),
              "Missing or reordered port message")
        check(_number(m["at_ms"]) and window["from_ms"] <= m["at_ms"] <= window["to_ms"],
              "Port time outside send log")
        at = round(m["at_ms"] * 1000)
        check(not entries or entries[-1]["at_us"] <= at, "Port messages out of time order")
        # On one worker handoffs are serial. Each time and duration
        # rounds separately to µs, so allow one unit at a shared edge.
        check(_number(m.get("took_ms", 0)) and at + 1 >= end, "Invalid or overlapping send durations")
        end = at + round(m.get("took_ms", 0) * 1000)
        since = m.get("since_start_ms")
        check(since is None if playback is None else type(since) in (int, float) and math.isfinite(since)
              and abs(at - round(playback["started_ms"] * 1000) - round(since * 1000)) <= 1,
              "Inconsistent playback clock")
        check(isinstance(kind, str) and _count(length) and length > 0 and m["outcome"] == "accepted",
              "Invalid or unconfirmed send")
        if kind.startswith("sysex_"):
            check(raw is None and length >= 2 and re.fullmatch(r"sysex_(other|universal|[0-9a-f]{2}h)", kind),
                  "Unexpected SysEx data")
        else:
            check(isinstance(raw, str), "Missing port message bytes")
            b = bytes.fromhex(raw)
            check(len(b) == length and b[0] >= 128 and b[0] != 0xf0 and max(b[1:], default=0) < 128
                  and kinds.get(b[0] & 0xf0, "other") == kind
                  and (kind == "other" or length == (2 if kind == "program_change" else 3)),
                  "Invalid port message bytes")
        entries.append(dict(number=n, at_us=at, kind=kind, bytes=raw, length=length))
        counts[kind] = counts.get(kind, 0) + 1
    check(log.get("sent") == counts and all(_count(v) for v in log["sent"].values()),
          "Accepted message counts differ from send log")
    if "gaps" in log:
        gaps = log["gaps"]
        check(gaps is None if len(entries) < 2 else isinstance(gaps, dict)
              and _count(gaps.get("count")) and gaps["count"] == len(entries) - 1,
              "Message count differs from send log gaps")
    return bounds, entries


def _port_grid(event, bounds, messages):
    """Two nominal worker periods. Never infer dispatch or a missing decision."""
    p = event["phase"]
    reserved = p.get("for_late_write", 0)
    fields = ("write_on_send_log_us", "proposed_lead_us", "next_from_start_us", "first_target_from_due_us")
    check(all(_count(p.get(k)) for k in fields)
          and all(_count(event.get(k)) for k in ("work_us", "wake_delay_us", "places"))
          and event["places"] > 0 and p["next_from_start_us"] >= 5000
          and min(7000, event["work_us"] + 1000) <= p["proposed_lead_us"] <= 7000
          and _count(p.get("during_alignment", 0)) and p.get("during_alignment", 0) <= 1
          and _count(p.get("during_work", 0))
          and _count(reserved) and reserved <= 2
          and p.get("during_alignment", 0) + p.get("during_work", 0) + reserved <= event["places"],
          "Invalid skipped-read phase")
    # Pace::step adds one tick and at most 7 ms lead, then rounds to
    # the nearest grid point. Undoing alignment can only move it earlier.
    check(p["first_target_from_due_us"] <= 22000, "Worker target beyond the next grid step")
    if reserved:
        # The penultimate worker tick was at or before the write and the
        # last one strictly after it. Next and lead truncate separately.
        target = p["next_from_start_us"] + p["proposed_lead_us"]
        check("during_alignment" in p and "during_work" in p and p["proposed_lead_us"] >= 5000
              and _count(p.get("prior_lead_us")) and 1000 <= p["prior_lead_us"] <= 7000
              and p["first_target_from_due_us"] == p["prior_lead_us"] + 10000
              and target - 20000 <= event["work_us"] <= target - 9999,
              "Invalid late-write reservation")
    if "during_alignment" in p and "during_work" in p:
        spacing = event["places"] - p["during_alignment"] - p["during_work"] - reserved
        # A spacing skip takes the first place at least half a tick
        # after the read began. advance_past_work runs separately.
        interval = p["next_from_start_us"] - 10000 * (p["during_work"] + reserved)
        check(interval >= 5000 and (not spacing or interval < 15000), "Invalid worker spacing")
    # Reverse skip_phase() using the actual start. wake_delay_us can exclude
    # previous work, so subtracting it from the start can give a false due time.
    gap = p["next_from_start_us"] + p["proposed_lead_us"] - 10000 * event["places"]
    # Without a wait, the previous read can have run past this deadline.
    # Otherwise the independently truncated intervals lose up to 2 µs.
    difference = p["first_target_from_due_us"] - gap - event["wake_delay_us"]
    wait = event.get("previous_wait")
    check(difference >= 0 and (wait is None or isinstance(wait, dict) and difference <= 2),
          "Inconsistent worker target on the send clock")
    first = p["write_on_send_log_us"] - event["work_us"] + gap
    # Rust truncates write - work + next + lead independently. The true
    # edge lies in (first - 1, first + 3) µs. The log rounds to nearest µs.
    # Whole µs distances of 4 or more are unambiguous.
    edges = [first, first + 10000, first + 20000]
    bins = [dict(start_us=t, accepted=[] if bounds[0] <= t - 4 and t + 10004 <= bounds[1] else None)
            for t in edges[:2]]
    boundary = []
    for m in messages:
        at = m["at_us"]
        if any(abs(at - edge) <= 3 for edge in edges):
            boundary.append(m)
        elif edges[0] < at < edges[-1]:
            dest = bins[int(at > edges[1])]["accepted"]
            if dest is not None:
                dest.append(m)
    return dict(nominal_10ms=bins, near_boundary=boundary)


def _receipt_window(trace, rows, reads, starts, skips, complete):
    """Mirror Trace::position, including pre-roll and the exclusive upper edge."""
    start, width, rate = (trace.get(k) for k in ("from_ms", "window_ms", "sample_rate"))
    check(_count(start) and _count(width) and width > 0 and _count(rate) and rate > 0,
          "Invalid note trace window")

    def selected(row):
        sample = row.get("sample")
        check("sample" in row and (sample is None or _count(sample)), "Invalid note trace sample")
        if sample is None:
            return start == 0
        return start * rate <= sample * 1000 < (start + width) * rate

    expected = set()
    for number, decision in starts.items():
        check((reads is None or decision["read"] <= reads) and _count(decision.get("read_us")),
              "Invalid note start time")
        if selected(decision) or "other_note_reads" in trace:
            expected.add(number)

    previous = None
    phase = None
    previous_other = False
    for other, row in rows:
        index, due, began = (row.get(k) for k in ("read", "due_us", "read_us"))
        target = row.get("target_grid_us")
        check(_count(index) and index > 0 and (reads is None or index <= reads)
              and _count(due) and _count(began) and due <= began and selected(row) != other
              and (not other or row["notes"])
              and "target_grid_us" in row and (target is None or _count(target) and 1000 <= target - due <= 7000)
              and all(_count(row.get(k)) for k in ("skipped_at_wake", "skipped_in_work")),
              "Invalid note read or worker target")
        if target is not None:
            check(phase is None or target % 10000 == phase, "Note target changed worker phase")
            phase = target % 10000
        if "other_note_reads" in trace and (complete or index in skips):
            check(row["skipped_at_wake"] + row["skipped_in_work"] == skips.get(index, 0),
                  "Note read differs from skip count")
        if previous is not None:
            # Inside the window every read is present. Outside it, only
            # note changes are kept. Every step is still at least 5 ms.
            gap = index - previous["read"]
            check(gap > 0 and (other or previous_other or gap == 1)
                  and due >= previous["read_us"] + 5000 * gap, "Missing or overlapping note reads")
            if previous["sample"] is not None:
                check(row["sample"] is not None and row["sample"] >= previous["sample"],
                      "Replay sample moved backwards")
            prior = previous["target_grid_us"]
            if prior is not None and target is not None:
                steps = gap + previous["skipped_at_wake"] + previous["skipped_in_work"]
                steps += sum(n for r, n in skips.items() if previous["read"] < r < index)
                minimum = prior + 10000 * steps
                check(target == minimum if complete or gap == 1 else target >= minimum,
                      "Note target differs from skipped reads")
        previous, previous_other = row, other
    return expected


def _read_stages(row):
    """Partition wall time up to the engine call. A missed voice read has no voice stamp."""
    marks = row.get("stages_us")
    check(isinstance(marks, dict) and _count(row.get("work_us"))
          and row.get("write") in ("none", "accepted"), "Incomplete replay stages")
    start = previous = row["read_us"]
    durations = {}
    for stamp, phase in (("window", "window"), ("voice", "voice"), ("snapshot", "analysis"),
                         ("policy", "snapshot"), ("decided", "policy"), ("write", "prepare")):
        check(stamp in marks, "Incomplete replay stages")
        value = marks[stamp]
        if stamp == "voice" and value is None:
            durations[phase] = None
            continue
        if stamp == "write" and row.get("write") == "none":
            check(value is None, "Unexpected replay write")
            break
        check(_count(value) and previous <= value <= start + row["work_us"] + 1,
              "Inconsistent replay stages")
        durations[phase] = value - previous
        previous = value
    # The pitch observer runs after the full voice frame and before the
    # snapshot. A repeated poll (batch zero) still requires that frame.
    pitch = row.get("pitch_work_us")
    if pitch is not None:
        check(marks["voice"] is not None and _count(pitch) and pitch <= durations["analysis"],
              "Pitch work outside replay analysis")
    return durations, previous


def _note_receipts(run, log, handoffs, reads, starts, events, complete):
    """Inspect only directly traced commands in an isolated, accepted take."""
    trace = run["note_trace"]
    check(isinstance(trace.get("reads", []), list), "Malformed note trace")
    rows = note_rows(trace)
    check(all(isinstance(r, dict) and isinstance(r.get("notes"), list)
          and all(isinstance(n, dict) for n in r["notes"]) for _, r in rows), "Malformed note trace")
    extended = "other_note_reads" in trace
    staged = "stages" in trace or any("stages_us" in row for _, row in rows)
    check(not staged or extended, "Replay stages require note reads outside the window")
    if ("timing" not in trace and not extended and not any(
            "target_grid_us" in r or "due_us" in r or any(k in n for n in r["notes"]
            for k in ("enqueue_us", "drain_us", "worker_grid_us")) for _, r in rows)):
        return None  # Older traces have port timestamps but no worker clock.
    check(not trace.get("dropped_other_notes") and handoffs is not None
          and "took_ms" in log["message_columns"] and "reads" in trace and all(
          _count(trace.get(k)) and trace[k] == 0 for k in ("dropped_reads", "dropped_notes", "dropped_starts")),
          "Note receipts require a complete trace and numbered send log")
    panels = ("LEFT", "CENTER", "RIGHT")
    messages = {m["number"]: m for m in handoffs}
    column = log["message_columns"].index("took_ms")
    durations = {m["number"]: round(raw[column] * 1000)
                 for m, raw in zip(handoffs, log["messages"], strict=True)}

    details, offsets = [], []
    if extended:
        # Validate the policy waits on both sides of the window, including
        # reads shared with the skip report, before trusting the timestamps.
        late_trace_reads(trace, events)
    skips = {e["read"]: e["places"] for e in events}
    expected = _receipt_window(trace, rows, reads, starts, skips, complete)
    traced_starts = set()
    last_message, last_end, last_enqueue = -1, 0, 0
    last_worker = None
    held = set() if extended else None

    def check_batch(notes, began, row=None):
        nonlocal last_message, last_end, last_enqueue, last_worker
        stages = _read_stages(row) if staged and row is not None else None
        batch = None
        for note in notes:
            number, channel, key, enqueue, drain, sent, took = fields = tuple(note.get(k) for k in (
                "message", "channel", "note", "enqueue_us", "drain_us", "sent_us", "send_time_us"))
            # Restore reports use one-based panel numbers and omit velocity.
            velocity = note.get("velocity", 0 if row is None else None)
            worker = note.get("worker_grid_us")
            check(all(map(_count, fields)) and _count(velocity) and number > last_message and number in messages
                  and note.get("dispatch") == "accepted" and began <= enqueue <= drain <= sent
                  and (not extended or row is None or enqueue - began <= row["work_us"] + 1)
                  and "worker_grid_us" in note and (worker is None or type(worker) is int and worker <= drain),
                  "Missing or inconsistent note receipt")
            # A single FIFO worker drains once per batch and sends serially.
            # Different batches may be handled on the same worker tick.
            check((drain if batch is None else sent) >= last_end, "Overlapping note dispatch")
            check(batch is None or batch == (enqueue, drain, worker), "Conflicting batch timing")
            if worker is not None:
                check(last_worker is None or worker >= last_worker, "Worker tick moved backwards")
                last_worker = worker
            batch = enqueue, drain, worker
            last_message, last_end, last_enqueue = number, sent + took, enqueue
            m = messages[number]
            check(m["kind"] == ("note_on" if velocity else "note_off") and 1 <= channel <= len(panels)
                  and note.get("panel") == (channel if row is None else panels[channel-1]),
                  "Wrong note receipt channel or kind")
            status, pitch, value = bytes.fromhex(m["bytes"])
            check((status & 15, pitch, value) == (channel-1, key, velocity)
                  and 0 <= durations[number] - took <= 1, "Note differs from send log")
            if held is not None:
                pair = channel, key
                check((pair in held) == (velocity == 0), "Note conflicts with previous keys")
                if velocity:
                    held.add(pair)
                else:
                    held.remove(pair)
            # The sidecar rounds times, the policy truncates them. All
            # matches must agree on one origin within a single microsecond.
            offsets.append(m["at_us"] - sent)
            if row is None:
                check(velocity == 0, "Restoration cannot start a note")
                continue  # No policy read or intended grid for these releases.
            index, target = row["read"], row["target_grid_us"]
            if velocity:
                decision = starts.get(number)
                check(decision is not None and decision["read"] == index
                      and decision["read_us"] == began and decision["sample"] == row["sample"]
                      and (not extended or _count(decision.get("wake_delay_us"))
                           and decision["wake_delay_us"] == row["wake_delay_us"]),
                      "Note receipt differs from start decision")
                traced_starts.add(number)
            ticks = None
            if worker is not None and target is not None:
                ticks, remainder = divmod(worker - target, 10000)
                # offset_us truncates toward zero on both sides of policy
                # start. A negative fractional tick can round up by one.
                check(not remainder or worker <= 0 and remainder == 1, "Worker tick off target phase")
            details.append(dict(read=index, message=number, kind=m["kind"], worker_ticks_from_target=ticks,
                                read_from_target_us=None if target is None else began-target,
                                enqueue_from_target_us=None if target is None else enqueue-target,
                                drain_from_target_us=None if target is None else drain-target,
                                port_from_target_us=None if target is None else sent-target, send_time_us=took))
            if stages is not None:
                elapsed, write = stages
                check(write <= enqueue, "Replay write follows enqueue")
                details[-1]["before_enqueue_us"] = dict(elapsed, admission=enqueue-write)

    completed = 0
    for _, row in rows:
        began = row["read_us"]
        if staged:
            # The two durations truncate independently. Their sum is a
            # lower bound even when sparse note reads skip intervening work.
            check(began >= completed, "Replay read overlaps prior work")
            completed = began + row["work_us"] + row["after_write_us"]
        check(began >= last_enqueue, "Read before prior batch submission")
        check(not row["notes"] or row.get("write") == "accepted", "Note batch was not admitted")
        check_batch(row["notes"], began, row)
        keys = row.get("keys")
        check(isinstance(keys, list) and len(keys) == len(panels) and all(
            isinstance(group, list) and all(_count(k) and k < 128 for k in group)
            and group == sorted(set(group)) for group in keys), "Invalid note keys")
        current = {(c, k) for c, group in enumerate(keys, 1) for k in group}
        check(held is None or held == current, "Note receipts differ from held keys")
        held = current
    if extended:
        # A missing final note-off has no later key snapshot to expose it.
        # Only the separately observed restoration batch may close those keys.
        restored = run.get("restored", {})
        check(isinstance(restored, dict), "Invalid note restoration")
        releases = restored.get("release_dispatch", [])
        planned = restored.get("notes_released", [])
        sounding = run["notes"].get("sounding", len(held))
        check(_count(sounding) and sounding == len(held)
              and isinstance(releases, list) and isinstance(planned, list)
              and len(releases) == len(planned) == len(held)
              and all(isinstance(n, dict) and _count(n.get("panel")) and _count(n.get("note"))
                      for n in releases + planned)
              and all((r["panel"], r["note"]) == (p["panel"], p["note"]) for r, p in zip(releases, planned)),
              "Missing or inconsistent release receipts")
        check_batch(releases, max(last_enqueue, rows[-1][1]["read_us"] if rows else 0))
        check(not held, "Missing final release")
    check(not offsets or max(offsets)-min(offsets) <= 1, "Inconsistent port and note clocks")
    check(traced_starts == expected, "Missing receipt for a traced start")
    ticks = [d["worker_ticks_from_target"] for d in details]
    count = sum(d["kind"] == "note_on" for d in details)
    return dict(starts=count, releases=len(details)-count, unknown_grid=ticks.count(None),
                intended_tick=ticks.count(0), earlier_tick=sum(t is not None and t < 0 for t in ticks),
                later_tick=sum(t is not None and t > 0 for t in ticks), late_threshold_us=1000,
                late_on_intended_tick=sum(d["worker_ticks_from_target"] == 0 and d["port_from_target_us"] >= 1000
                                          for d in details), details=details)


def _analysis_coverage(timing):
    """Whole-run evidence only. A skip does not identify which input, if any, was lost."""
    row = timing.get("replay_coverage")
    check(isinstance(row, dict), "Invalid replay coverage")
    rate, size = row.get("sample_rate"), row.get("source_samples")
    check(_count(rate) and rate and _count(size), "Invalid replay source size or rate")

    def gap(layer):
        check(isinstance(layer, dict), "Invalid replay analysis window")
        missing, first = layer.get("uncovered_samples"), layer.get("first_uncovered_sample")
        check(_count(missing) and (first is None if not missing else _count(first) and first + missing <= size),
              "Invalid first missing sample or total")
        return dict(uncovered_samples=missing, first_uncovered_sample=first)

    def subset(narrow, wide):
        # Every missed sample from a longer window must also be missing
        # from the shorter one. Equal totals mean the missing sets coincide.
        n, w = narrow["uncovered_samples"], wide["uncovered_samples"]
        return (n >= w and (not w or narrow["first_uncovered_sample"] <= wide["first_uncovered_sample"])
                and (n != w or narrow == wide))

    full = gap(row)
    covered = row.get("covered_samples")
    check(_count(covered) and covered + full["uncovered_samples"] == size, "Inconsistent replay coverage")
    result = dict(sample_rate=rate, source_samples=size, full=full)
    if "level" in row or "spectrum" in row:
        for name in ("level", "spectrum"):
            feature = gap(row.get(name))
            width = row[name].get("window_samples")
            check(_count(width) and width > 0 and subset(feature, full), f"Inconsistent {name} coverage")
            result[name] = feature
        for a, b in (("level", "spectrum"), ("spectrum", "level")):
            if row[a]["window_samples"] <= row[b]["window_samples"]:
                check(subset(result[a], result[b]), "Inconsistent replay window nesting")
    if "pitch_grid" in timing:
        grid = timing["pitch_grid"]
        keys = ("observations", "omitted", "discontinuities")
        check(isinstance(grid, dict) and all(_count(grid.get(k)) for k in keys), "Invalid pitch coverage")
        check(not grid["omitted"] or grid["discontinuities"], "Pitch omission without a discontinuity")
        result["pitch_grid"] = {k: grid[k] for k in keys}
    return result


def timing_report(run, log, *, note_receipts=False):
    """Show accepted CC spacing near missed reads. Never score a take here.

    On older builds the relative replay clock cannot locate an exact write.
    Give only the interval between adjacent matched note decisions in that case.
    """
    timing = run["read_timing"]
    check("first_skips" in timing and "last_skip" in timing, "Missing policy skip list")
    events = policy_skips(timing)
    reads = timing.get("reads", run.get("ticks"))
    check(reads is None or _count(reads) and run.get("ticks", reads) == reads, "Inconsistent read total")
    check(_count(timing["skip_events"]) and len(events) <= timing["skip_events"]
          and (reads is None or timing["skip_events"] <= reads)
          and all(_count(e.get("read")) and e["read"] > 0 and (reads is None or e["read"] <= reads)
                  and _count(e.get("places")) and e["places"] > 0 for e in events)
          and all(a["read"] < b["read"] for a, b in zip(events, events[1:])),
          "Missing or reordered skip identifiers")

    if "skipped_reads" in run:
        retained = sum(e["places"] for e in events)
        missing = timing["skip_events"] - len(events)
        total = run["skipped_reads"]
        check(_count(total) and total >= retained + missing and (missing or total == retained),
              "Inconsistent skipped read count")

    def has_grid(e):
        return (e.get("phase") or {}).get("first_target_from_due_us") is not None

    grids = {}
    handoffs = None
    # A missing phase must not turn a damaged numbered log into evidence.
    if any(map(has_grid, events)) or "number" in log["message_columns"]:
        bounds, handoffs = _grid_messages(log)
        origin = previous = None
        low = high = 0
        for event in events:
            phase = event.get("phase")
            if phase:
                write = phase.get("write_on_send_log_us")
                check(_count(write) and (previous is None or write > previous), "Reordered policy write times")
                previous = write
            if has_grid(event):
                grid = _port_grid(event, bounds, handoffs)
                target = grid["nominal_10ms"][0]["start_us"]
                if origin is None:
                    origin = target
                # Unwrap around the first target. All pairs must fit the
                # same rounding span, even those on opposite sides of zero.
                offset = (target - origin + 5000) % 10000 - 5000
                low, high = min(low, offset), max(high, offset)
                check(high - low <= 3, "Worker grid clock changed")
                grids[event["read"]] = grid
    panels = ["LEFT", "CENTER", "RIGHT"]
    if note_receipts:
        trace = run.get("note_trace")
        check(isinstance(trace, dict) and isinstance(trace.get("start_decisions"), list)
              and isinstance(run.get("notes"), dict) and _count(run["notes"].get("started"))
              and _count(trace.get("dropped_starts")) and all(
                  isinstance(s, dict) and s.get("panel") in panels and _count(s.get("read")) and s["read"] > 0
                  and _count(s.get("note")) and _count(s.get("velocity")) for s in trace["start_decisions"]),
              "Invalid note start decisions")
    check_wire(run, log)
    starts = run["note_trace"]["start_decisions"]
    by_panel = {p: iter([s for s in starts if s["panel"] == p]) for p in panels}
    numbered_starts = {}
    onsets, controls, traffic = [], [], []
    fine = [[], []]
    held = 0
    for row in log["messages"]:
        m = dict(zip(log["message_columns"], row, strict=True))
        if m["kind"] not in ("note_on", "note_off", "cc"):
            continue
        at = round(m["at_ms"] * 1000)
        status, key, value = bytes.fromhex(m["bytes"])
        check(not traffic or at >= traffic[-1][0], "Port messages out of time order")
        traffic.append((at, m["kind"], key, value))
        if m["kind"] == "note_off":
            held -= 1
            continue
        channel = status & 15
        # PSU-3302 shares a MIDI channel with a panel in the normal layout.
        if m["kind"] == "cc" and key in (16, 17, 18, 19, 20, 22, 23, 24, 25, 26, 27, 28):
            check(channel + 1 == log.get("global_channel", 1), "Unexpected mixer channel")
            controls.append((at, f"MIXER CC{key}"))
            continue
        if channel >= len(panels):
            continue
        panel = panels[channel]
        if m["kind"] == "note_on":
            held += 1
            decision = next(by_panel[panel], None)
            check(decision is not None, "Port start without a matching decision")
            onsets.append((decision["read"], at))
            if note_receipts and "number" in m:
                numbered_starts[m["number"]] = decision
        else:
            controls.append((at, f"{panel} CC{key}"))
            if held and key == 34 and channel in (0, 1):
                fine[channel].append((at, value))
    rows = []
    for event in events:
        read = event["read"]
        phase = event.get("phase")
        before = max((i for i, _ in onsets if i < read), default=None)
        after = min((i for i, _ in onsets if i > read), default=None)
        selected = {}
        write = None
        context = first_interval = None
        if phase:
            write = phase["write_on_send_log_us"]
            check(log["window"]["from_ms"] * 1000 <= write <= log["window"]["to_ms"] * 1000,
                  "Write clock outside send log")
            low, high = write - 20000, write + 20000
            # A quiet ±20 ms window can still have held notes. Keep missing
            # levels unknown and exclude later restoration from the snapshot.
            levels = [None, None, None]
            prior = following = None
            sounding = 0
            for at, kind, key, value in traffic:
                if at > write:
                    following = at - write
                    break
                prior = at - write
                if kind == "cc" and 22 <= key <= 24:
                    levels[key - 22] = value
                elif kind == "note_on":
                    sounding += 1
                elif kind == "note_off":
                    sounding -= 1
            context = dict(from_first_start_us=write - onsets[0][1], previous_us=prior,
                           following_us=following, held=sounding, last_mixer_cc=levels)
            if "next_from_start_us" in phase:
                # Undo the 10 ms advances in Pace::step and advance_past_work.
                first_interval = phase["next_from_start_us"] - 10000 * event["places"]
        elif before is not None and after is not None:
            low = min(t for i, t in onsets if i == before)
            high = max(t for i, t in onsets if i == after)
        else:
            low, high = 1, 0
        for t, field in controls:
            if low <= t <= high:
                selected.setdefault(field, []).append(t)
        spacing = {field: [b - a for a, b in zip(times, times[1:])]
                   for field, times in selected.items() if len(times) > 1}
        offsets = {field: [t - write for t in times] for field, times in selected.items()} if write is not None else None
        rows.append(dict(read=read, places=event["places"], wake_us=event["wake_delay_us"],
                         work_us=event["work_us"], phase=phase, bracket_reads=[before, after],
                         first_interval_us=first_interval, port_context=context, port_grid=grids.get(read),
                         spacing_us=spacing, offsets_us=offsets, **previous_work_fields(event)))
    # Quick and linked CENTER hold RIGHT throughout the phrase. Exclude
    # setup and restoration. Equal counts alone cannot establish a pair.
    left, center = fine
    requested = {o["output"]: o["ccs_sent"] for rule in run.get("rules", []) for o in rule["outputs"]}
    same = bool(left) and [v for _, v in left] == [v for _, v in center]
    skew = max(abs(t - u) for (t, _), (u, _) in zip(left, center, strict=True)) if same else None
    pair = dict(requested=[requested.get(f"P{n} fine_cents") for n in (1, 2)],
                accepted=[len(left), len(center)], same_values=same, max_skew_us=skew)
    report = dict(events=timing["skip_events"], omitted_events=timing["skip_events"] - len(rows),
                  details=rows, fine_cc34=pair)
    if "replay_coverage" in timing:
        report["analysis_coverage"] = _analysis_coverage(timing)
    if note_receipts:
        report["note_receipts"] = _note_receipts(run, log, handoffs, reads, numbered_starts,
                                                 events, len(events) == timing["skip_events"])
    return report


def take(root, report):
    (policy, gain), ref, pcm = capture(root, report)
    job = json.loads(report.read_text())["job"]
    run = job["result"]["content"]
    check(not run["restored"]["kept"] and not run["restored"].get("pots_kept")
          and not run["skipped_reads"], "Incomplete restoration or skipped read")
    files = run["replay"]["saved"]["files"]
    synth = next(f for f in files if f["input"] == "synth")
    return Take(hashlib.sha256(ref).hexdigest(), hashlib.sha256(pcm).hexdigest(),
                job["started_unix_s"], policy, gain, synth["device"], root / synth["saved_wav"])


def compare(source, a, b):
    from pystoi import stoi
    # Reuse the native direct return, before the listening page's level adjustment.
    files = (source, a.file, b.file)
    x, y, z = (sr.samples(path, sr.RATE) for path in files)
    px, py, pz = map(sr.pitches, files)
    hx, hy, hz = map(sr.high_band, files)
    eligible, common, base, trial, _, _ = sr.paired_partials(x, y, z, px, py, pz, 40)

    def score(s, p, h, summary):
        _, hits, fifth, sixth = summary
        pitch = sr.pitch_score(px, p[:len(px)], 8)[2]
        middle, upper = sr.peak_match(x, s[:len(x)], 40)
        bright = sr.high_score(hx, h[:len(hx)], 8)[2]
        offset = sr.RATE * 40 // 1000
        estoi = float(stoi(x, s[offset:offset + len(x)], sr.RATE, extended=True))
        return Score(eligible, common, hits, fifth, sixth, pitch, middle[2], upper[2], bright, estoi)
    return score(y, py, hy, base), score(z, pz, hz, trial)


def decide(baseline, trial):
    """Conservative screen, not a significance test or a preference model."""
    scores = baseline + trial
    if (len(baseline) != 2 or len(trial) != 2 or len({s.eligible for s in scores}) != 1
            or any(s.eligible <= 0 or s.common * 2 < s.eligible
                   or any(v is None or not math.isfinite(v) for v in vars(s).values()) for s in scores)):
        return "repeat", ["incomplete common pitch or spectral evidence"]
    losses = []
    for metric in ("fifth", "sixth", "pitch", "middle", "upper", "bright", "estoi"):
        direction = -1 if metric in ("fifth", "sixth") else 1
        if max(direction * getattr(s, metric) for s in trial) < min(direction * getattr(s, metric) for s in baseline):
            losses.append(metric)
    if losses:
        return "keep baseline", losses
    if min(s.hits for s in trial) <= max(s.hits for s in baseline):
        return "repeat", ["joint fifth and sixth gain does not clear baseline variation"]
    return "blind listen", ["check unfamiliar words with fresh material"]


@dataclass(frozen=True)
class VowelScore:
    active: int
    source: float
    aligned: float
    own: float
    correlation: float
    pitch: int
    middle: int
    upper: int
    motion: int
    attacks: tuple


def attacks(source, reply):
    """Bright starts heard within 25 ms of the fixed 40 ms delay.

    Require three consecutive bright windows and count one reply at most
    once. This screens for loss of an attack, without classifying phonemes.
    """
    def starts(x):
        on = np.isfinite(x)
        return np.flatnonzero(on[:-2] & on[1:-1] & on[2:] & ~np.r_[False, on[:-3]])

    heard = list(starts(reply))
    kept = []
    for i in starts(source[:-sr.LIMIT]):
        nearest = min(heard, key=lambda j: abs(j - i - 8), default=None)
        if nearest is not None and abs(nearest - i - 8) <= 5:
            kept.append(int(i))
            heard.remove(nearest)
    return tuple(kept)


def vowel_score(source, take):
    paths = source, take.file
    a, b = (sr.features(path, split_middle=True) for path in paths)
    x, y = (sr.samples(path, sr.RATE) for path in paths)
    px, py = map(sr.pitches, paths)
    pitch = sr.pitch_score(px, py[:len(px)], 8)[2]
    middle, upper = sr.peak_match(x, y[:len(x)], 40)
    motion = sr.motion_match(x, y[:len(x)], 40)[0][3]
    return VowelScore(*sr.vowel_contrast(a, b, 8), pitch, middle[2], upper[2], motion,
                      attacks(*map(sr.high_band, paths)))


def decide_linked(baseline, trial):
    """Both trials must improve on the best control in each contrast measure."""
    rows = baseline + trial
    if (len(baseline) != 2 or len(trial) != 2 or len({(s.active, s.source) for s in rows}) != 1
            or any(v is None or not math.isfinite(v) for s in rows
                   for k, v in vars(s).items() if k != "attacks")):
        return "incomplete", ["missing or inconsistent evidence"]
    losses = []
    for name in ("aligned", "own"):
        def gap(s):
            return abs(s.source - getattr(s, name))
        if min(map(gap, baseline)) - max(map(gap, trial)) < 3:
            losses.append(name)
    for name in ("correlation", "pitch", "middle", "upper", "motion"):
        if min(getattr(s, name) for s in trial) < min(getattr(s, name) for s in baseline):
            losses.append(name)
    shared = set(baseline[0].attacks).intersection(baseline[1].attacks)
    if not shared or any(shared.difference(s.attacks) for s in trial):
        losses.append("bright starts")
    if losses:
        return "keep baseline", losses
    return "advance", ["acoustic screen only"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recordings", type=Path, nargs="?")
    parser.add_argument("reports", type=Path, nargs="*", metavar="REPORT")
    parser.add_argument("--timing-only", type=Path, nargs=2, metavar=("REPORT", "SEND_LOG"),
                        help="Inspect one excluded take's MIDI spacing without reading or scoring audio")
    parser.add_argument("--note-receipts", action="store_true",
                        help="With --timing-only, check traced note handoffs against the worker grid")
    parser.add_argument("--linked", action="store_true", help="Screen the measured CENTER pair against Quick")
    parser.add_argument("--wire", type=Path, nargs=4, metavar="SEND_LOG", help="Verify four isolated MIDI logs in take order")
    args = parser.parse_args()
    if args.note_receipts and not args.timing_only:
        parser.error("--note-receipts requires --timing-only REPORT SEND_LOG")
    if args.timing_only:
        if args.recordings or args.reports or args.linked or args.wire:
            parser.error("Use --timing-only REPORT SEND_LOG alone")
        run, log = wire_evidence(*args.timing_only)
        print(json.dumps(timing_report(run, log, note_receipts=args.note_receipts), indent=2))
        return
    if not args.recordings or len(args.reports) != 4:
        parser.error("Provide the recordings directory and four reports in A B B A order")
    if args.linked and not args.wire:
        parser.error("--linked requires --wire with four isolated send logs in take order")
    root = args.recordings.resolve(strict=True)
    takes = [take(root, report) for report in args.reports]
    parameter, before, after = validate(takes, linked=args.linked)
    if args.wire:
        for i, (report, path) in enumerate(zip(args.reports, args.wire, strict=True)):
            run, log = wire_evidence(report, path)
            positions = check_wire(run, log, linked=args.linked and i in (1, 2))
            print(f"Take {i+1} verified {run['notes']['started']} starts and releases, {len(positions)} linked settings")
    source = root / json.loads(args.reports[0].read_text())["input"]["file"]
    if args.linked:
        a, b, c, d = (vowel_score(source, t) for t in takes)
        pairs = [(a, b), (d, c)]
        verdict, why = decide_linked([a, d], [b, c])
    else:
        pairs = [compare(source, takes[i], takes[j]) for i, j in [(0, 1), (3, 2)]]
        verdict, why = decide(*map(list, zip(*pairs)))
    print(f"{parameter}  {before} -> {after}    alignment 40 ms")
    print("take", *vars(pairs[0][0]), sep="\t")
    for i, pair in enumerate(pairs, 1):
        for name, row in zip("AB", pair):
            print(f"{name}{i}", *(round(v, 4) if isinstance(v, float) else v for v in vars(row).values()), sep="\t")
    print(verdict, ", ".join(why), sep=": ")


if __name__ == "__main__":
    main()
