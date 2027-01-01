"""Compare app wait timestamps with Python clock readings on the same Mac and boot.

Samples only the host clock. Opens no audio, MIDI, network or application
connection. Coincidence alone cannot identify why either process was late.
For a coincident return with arm_delay_us, relative_wait estimates the
overlap remaining if the relative timer request began at the entry stamp.
refreshed_after_us, when present, describes discarded preparation. Only
the submitted request's arm_delay_us contributes to the estimate.
policy_read rows cover non-skipped reads at least 1 ms late in the trace
window and any recorded note changes elsewhere. Each read counts once,
including chords. A late start can follow a punctual timer return.
policy_stopped identifies a late timer return on the final traced read
when the run stopped before pacing. Its skip and work counts are unknown.
Older traces can omit timer evidence or cover only the window.
For a policy skip, previous_work describes the immediately preceding read.
due_gap_us spans the two deadlines. start_delay_us is the previous start's
lateness against its own deadline. work_us runs from start through the
policy write and after_write_us from there through choosing the next slot.
"""
import argparse
import json
from pathlib import Path
import sys
import time


CLOCK = "CLOCK_UPTIME_RAW"
STEP_US = 3000
PREVIOUS_WORK_SCOPE = (
    "overhang_us measures how late the preceding read finished relative to this read's deadline. "
    "It includes write_overhang_us, the portion through the policy write. Both are zero if early. "
    "wake_delay_us starts at the later of that finish and this deadline. "
    "Intervals include preemption and do not measure MIDI delivery or audio onset."
)
SCOPE = dict(
    probe_scope=(
        f"probe_late_us measures the time between clock readings around time.sleep minus {STEP_US} us. "
        "Preemption before sleep or after return counts too. "
        "Coincident readings cannot establish kernel wake times or a shared cause."
    ),
    uncertainty_scope=(
        "uncertainty_us covers app clock alignment. The overlap and gap checks add 1 us for probe "
        "timestamp truncation. Neither bounds scheduling delays."
    ),
)


def sample(seconds):
    if sys.platform != "darwin" or not hasattr(time, CLOCK):
        raise ValueError("Sampling requires CLOCK_UPTIME_RAW on macOS")
    if not 1 <= seconds <= 300:
        raise ValueError("Sample for 1 to 300 seconds")

    def now():
        return time.clock_gettime_ns(time.CLOCK_UPTIME_RAW) // 1000

    end = now() + seconds * 1_000_000
    rows = []
    while (entry := now()) < end:
        time.sleep(STEP_US / 1_000_000)
        rows.append([entry, entry + STEP_US, now()])
    return dict(clock=CLOCK, waits=rows, **SCOPE)


def probe_rows(data):
    rows = data["waits"]
    if data.get("clock") != CLOCK or not rows:
        raise ValueError("Expected Mac raw uptime waits")
    previous = 0
    for entry, due, end in rows:
        if not (all(type(n) is int for n in (entry, due, end)) and
                previous <= entry and due == entry + STEP_US and end >= due):
            raise ValueError("Malformed or overlapping probe waits")
        previous = end
    return rows


def stamp_fields(wait):
    if not isinstance(wait, dict):
        raise ValueError("Invalid application clock stamp")
    entry, due, end, error = (wait.get(k) for k in ("entered_us", "due_us", "returned_us", "uncertainty_us"))
    if not all(type(n) is int and n >= 0 for n in (entry, due, end, error)) or end < max(entry, due):
        raise ValueError("Invalid application clock stamp")
    arm = wait.get("arm_delay_us")
    if arm is not None and (type(arm) is not int or arm < 0):
        raise ValueError("Invalid arm_delay_us")
    if "refreshed_after_us" in wait:
        discarded = wait["refreshed_after_us"]
        if (type(discarded) is not int or not 1000 <= discarded <= entry + error
                or arm != 0 or entry > due or end - due < 1000):
            raise ValueError("Invalid refreshed_after_us")
    return entry, due, end, error, arm


def compare_wait(wait, rows):
    if wait is None:
        return dict(outcome="no_wait_stamp")
    entry, due, end, error, arm = stamp_fields(wait)
    if error > 100:
        return dict(outcome="uncertain_clock")
    if entry > due:
        return dict(outcome="entered_after_deadline")
    if rows[0][0] > end + error or rows[-1][2] < due - error:
        return dict(outcome="outside_probe")

    # Include quantization of the probe's timestamps as well as the
    # application clock bracket. Require the result across the whole bound.
    margin = error + 1
    observed = []
    for _, target, returned in rows:
        if returned < due - margin:
            continue
        if target > end + margin:
            break
        overlap = min(end, returned) - max(due, target)
        gap = returned - end
        if overlap >= 1000 + margin and abs(gap) + margin <= 500:
            result = dict(outcome="coincident_returns", overlap_us=overlap, return_gap_us=gap,
                          probe_late_us=returned - target, earlier_returns=len(observed))
            if arm is not None:
                # The request was calculated before entry. Shift only the
                # app deadline and intersect with this same probe interval.
                nominal = due + arm
                result["relative_wait"] = dict(
                    nominal_due_us=nominal, excess_us=max(0, end - nominal),
                    overlap_us=max(0, min(end, returned) - max(nominal, target)),
                    scope=("Estimates in whole microseconds assuming the timer starts at entry. "
                           "The kernel arm time and cause of any excess are unknown."))
            return result
        if due + margin < returned < end - 500 - margin:
            observed.append(returned)
    if observed:
        return dict(outcome="probe_ran_during_delay", earlier_returns=len(observed),
                    last_return_before_end_us=end - observed[-1])
    return dict(outcome="inconclusive")


def previous_work_fields(event):
    """Validate the preceding read when available. Older reports omit it."""
    if "previous_work" not in event:
        return {}
    previous = event["previous_work"]
    fields = ("due_gap_us", "start_delay_us", "work_us", "after_write_us",
              "write_overhang_us", "overhang_us")
    if (not isinstance(previous, dict) or type(event.get("read")) is not int or event["read"] <= 1
            or any(type(previous.get(k)) is not int or previous[k] < 0 for k in fields)):
        raise ValueError("Invalid previous_work for policy skip")
    written, total = previous["write_overhang_us"], previous["overhang_us"]
    # advance_past_work keeps the newest due place. A timer is requested
    # only when that place was still ahead of the previous finish.
    waited = event.get("previous_wait") is not None
    if written > total or total >= 10000 or (waited and total):
        raise ValueError("Invalid previous_work overhang or wait")
    if previous["due_gap_us"] - previous["start_delay_us"] < 5000:
        raise ValueError("Invalid previous_work spacing")
    # Both overhangs use the same write instant and deadline. A write
    # before the deadline can hide some of the time spent after writing.
    tail = previous["after_write_us"]
    if total > written + tail + 1 or (written and total < written + tail):
        raise ValueError("Inconsistent previous_work write and finish")
    # Each interval is floored separately. The difference of two summed
    # intervals and one subtracted interval can lose or gain one unit.
    write = previous["start_delay_us"] + previous["work_us"] - previous["due_gap_us"]
    finish = write + previous["after_write_us"]
    if not (max(0, write - 1) <= written <= max(0, write + 1)
            and max(0, finish - 1) <= total <= max(0, finish + 2)):
        raise ValueError("Inconsistent previous_work durations")
    phase = event.get("phase") or {}
    if phase.get("first_target_from_due_us") is not None:
        parts = (phase["first_target_from_due_us"], phase.get("next_from_start_us"),
                 phase.get("proposed_lead_us"), event.get("places"), event.get("wake_delay_us"))
        if any(type(v) is not int or v < 0 for v in parts):
            raise ValueError("Invalid previous_work phase")
        target, interval, lead, places, wake = parts
        # Target = interval + lead - skipped ticks + wake + overhang.
        # A timer makes the overhang exactly zero. A capped lead is
        # also integral. Neither contributes a fractional microsecond.
        max_carry = 3 - int(waited) - int(lead == 7000)
        if lead > 7000 or not 0 <= target - interval - lead + 10000 * places - wake - total <= max_carry:
            raise ValueError("Inconsistent previous_work with policy phase")
    return dict(previous_work={k: previous[k] for k in fields}, previous_work_scope=PREVIOUS_WORK_SCOPE)


def policy_stamp(event, *, traced=False):
    # Validate each copy before equality comparisons (False equals 0).
    wait = event.get("previous_wait")
    if wait is None:
        return None
    if not isinstance(wait, dict):
        raise ValueError("Invalid policy timer")
    stamp = wait.get("host_wait")
    if stamp is not None:
        entry, due, end, _, _ = stamp_fields(stamp)
        # Older skip reports can omit the timer counters. A host stamp
        # always describes one clean return from the timer call.
        count = wait.get("events", None if traced else 1)
        wake = event.get("wake_delay_us")
        if (type(count) is not int or count != 1
                or any(type(wait.get(k, 0)) is not int or wait.get(k, 0) != 0 for k in ("interrupts", "timeouts"))
                or wait.get("fallback", False) is not False
                or type(wake) is not int or not 1000 <= end - due <= wake + 1
                or (traced and entry > due)):
            raise ValueError("Inconsistent policy host wait")
        if "kernel_ms" in wait:
            # Both raw endpoints are truncated independently.
            ms = wait["kernel_ms"]
            if type(ms) not in (int, float) or not abs(ms * 1000 - (end - entry)) <= 1:
                raise ValueError("Inconsistent policy timer duration")
    return stamp


def check_wait_order(stamps):
    # Policy waits are serial even across the two trace streams and
    # skip-only reads. Allow both clock brackets at a shared edge.
    earliest_return = 0
    seen = set()
    for read in sorted(stamps):
        stamp = stamps[read]
        if stamp is None:
            continue
        entry, due, end, error, _ = stamp_fields(stamp)
        if (entry, due, end) in seen or entry + error < earliest_return:
            raise ValueError("Repeated, overlapping or reordered policy waits")
        seen.add((entry, due, end))
        earliest_return = max(earliest_return, end - error)


def replay_context(phase):
    """Classify the reads bracketing a skip, never infer what a skipped read would send."""
    if "replay_window" not in phase:
        if "following_window" in phase:
            raise ValueError("Missing first replay window")
        return {}
    windows = [phase["replay_window"]]
    if "following_window" in phase:
        windows.append(phase["following_window"])
    bounds = []
    for w in windows:
        if (not isinstance(w, dict)
                or any(type(w.get(k)) is not int or w[k] < 1 for k in
                       ("sample_rate", "source_samples", "window_samples"))
                or any(type(w.get(k)) is not int or w[k] < 0 for k in ("cc_changes", "note_events"))
                or "sample" not in w or "source_in_window" not in w):
            raise ValueError("Invalid replay window")
        sample = w["sample"]
        if sample is not None and (type(sample) is not int or sample < 0):
            raise ValueError("Invalid replay window sample")
        end = 0 if sample is None else sample + 1
        source = w["source_samples"]
        overlap = max(0, min(source, end) - max(0, end - w["window_samples"]))
        if w.get("region") == "unavailable":
            if w["source_in_window"] is not None:
                raise ValueError("Unavailable replay window with source data")
        else:
            region = ("pre_roll" if not end else "source" if end <= source else
                      "window_overlap" if overlap else "padded_tail")
            if (w.get("region") != region or type(w["source_in_window"]) is not int
                    or w["source_in_window"] != overlap):
                raise ValueError("Inconsistent replay window")
        if (end < (bounds[-1] if bounds else 0)
                or any(w[k] != windows[0][k] for k in ("sample_rate", "source_samples", "window_samples"))):
            raise ValueError("Mismatched replay windows")
        bounds.append(end)
    return dict(replay_regions=[w["region"] for w in windows],
                idle_tail_bracket=(len(windows) == 2 and all(
                    w["region"] == "padded_tail" and not w["cc_changes"] and not w["note_events"]
                    for w in windows)))


def validate_skip(event):
    if (not isinstance(event, dict) or type(event.get("read")) is not int or event["read"] < 1
            or any(type(event[k]) is not int or event[k] < 0
                   for k in ("places", "wake_delay_us", "work_us", "after_write_us") if k in event)):
        raise ValueError("Invalid policy skip observation")
    policy_stamp(event)
    phase = event.get("phase")
    if phase is None:
        return
    if not isinstance(phase, dict):
        raise ValueError("Invalid policy skip phase")
    replay_context(phase)
    if "during_work" in phase:
        passed = phase["during_work"]
        if type(passed) is not int or type(event.get("places")) is not int or not 0 <= passed <= event["places"]:
            raise ValueError("Invalid policy skip phase")


def policy_skips(timing):
    skips = list(timing.get("first_skips", []))
    last = timing.get("last_skip")
    for event in skips:
        validate_skip(event)
    if last is not None:
        validate_skip(last)
        if not skips or last != skips[-1]:
            skips.append(last)
    if any(a["read"] >= b["read"] for a, b in zip(skips, skips[1:])):
        raise ValueError("Conflicting or reordered policy skips")
    return skips


def note_rows(trace):
    """Merge two independently ordered streams. Never use per-panel decisions as reads."""
    if "other_note_reads" not in trace and "dropped_other_notes" not in trace:
        return [(False, row) for row in trace.get("reads", [])]
    dropped = trace.get("dropped_other_notes")
    if type(dropped) is not int or dropped < 0:
        raise ValueError("Invalid count of dropped note events")
    rows = []
    for other, key in ((False, "reads"), (True, "other_note_reads")):
        stream = trace.get(key)
        if not isinstance(stream, list):
            raise ValueError("Missing note trace rows")
        prior = 0
        for row in stream:
            if not isinstance(row, dict) or type(row.get("read")) is not int or row["read"] <= prior:
                raise ValueError("Duplicate or reordered policy trace reads")
            if "previous_wait" not in row or (other and not (isinstance(row.get("notes"), list) and row["notes"])):
                raise ValueError("Missing timing or notes for a traced read")
            prior = row["read"]
            rows.append((other, row))
    rows.sort(key=lambda item: item[1]["read"])
    if any(a["read"] == b["read"] for (_, a), (_, b) in zip(rows, rows[1:])):
        raise ValueError("Policy read both inside and outside the trace window")
    return rows


def check_replay_evidence(timing, skips, trace):
    """Reject contradictory receipts without requiring a complete trace."""
    coverage = timing.get("replay_coverage")
    zero_note_reads = set()
    for skip in skips:
        phase = skip.get("phase") or {}
        for offset, key in enumerate(("replay_window", "following_window")):
            if key not in phase:
                continue
            window = phase[key]
            if coverage is not None and (not isinstance(coverage, dict) or any(
                    type(coverage.get(k)) is not int or coverage[k] != window[k]
                    for k in ("source_samples", "sample_rate"))):
                raise ValueError("Conflicting replay window and source coverage")
            if window["note_events"] == 0:
                zero_note_reads.add(skip["read"] + offset)
    # A retained request proves presence even if dispatch failed or other
    # events were dropped. A missing trace row proves nothing about silence.
    if not zero_note_reads:
        return
    for _, row in note_rows(trace):
        if row.get("notes") and row.get("read") in zero_note_reads:
            raise ValueError("Conflicting replay window and note request")
    for start in trace.get("start_decisions") or ():
        if start.get("read") in zero_note_reads:
            raise ValueError("Conflicting replay window and start decision")


def late_trace_reads(trace, skips, *, stopped_read=None):
    """Compare each wait at most once, including reads requesting several notes."""
    known = {e["read"]: e for e in skips}
    stamps = {read: (e.get("previous_wait") or {}).get("host_wait") for read, e in known.items()}
    late = []
    prior = 0
    for _, event in note_rows(trace):
        if "previous_wait" not in event:  # Historical traces lack timer receipts.
            continue
        read = event["read"]
        if type(read) is not int or read <= prior:
            raise ValueError("Duplicate or reordered policy trace reads")
        prior = read
        wake = event["wake_delay_us"]
        if any(type(event[k]) is not int or event[k] < 0 for k in ("wake_delay_us", "read_us", "due_us")):
            raise ValueError("Invalid policy trace delay")
        wait = event["previous_wait"]
        stamp = stamps[read] = policy_stamp(event, traced=True)
        # Each offset truncates independently. A clean host stamp can
        # precede observation of the wake, but cannot follow that start.
        delay = event["read_us"] - event["due_us"]
        if wake > delay or (wait is not None and delay > wake + 1):
            raise ValueError("Inconsistent policy trace delay")
        # pitch_grid::Observer crosses at most five 5 ms boundaries in
        # 21 ms. A larger gap keeps only the newest observation. The
        # batch is already recorded if the policy stops before writing.
        batch, pitch = event["pitch_batch"], event["pitch_work_us"]
        if (batch, pitch) != (None, None) and not (
                type(batch) is int and 0 <= batch <= 5 and type(pitch) is int and pitch >= 0):
            raise ValueError("Invalid policy trace pitch batch")
        fields = ("skipped_at_wake", "skipped_in_work", "work_us", "after_write_us")
        if all(event[k] is None for k in fields) and read not in known:
            if read == stopped_read and stamp is not None:
                late.append((event, stamp))
            continue  # Stopped before the pacing check. Skip status unknown.
        if any(type(event[k]) is not int or event[k] < 0 for k in fields):
            raise ValueError("Invalid policy trace work or skips")
        if pitch is not None and pitch > event["work_us"]:
            raise ValueError("Policy trace pitch work exceeds read work")
        places = event["skipped_at_wake"] + event["skipped_in_work"]
        if read in known:
            skip = known[read]
            phase = skip.get("phase") or {}
            if (not places or places != skip["places"]
                    or ("during_work" in phase and phase["during_work"] != event["skipped_in_work"])
                    or any(event[k] != skip[k] for k in ("wake_delay_us", "work_us", "after_write_us", "previous_wait"))):
                raise ValueError("Conflicting policy skip and trace read")
        elif not places and wake >= 1000:
            late.append((event, stamp))
    check_wait_order(stamps)
    return late


def compare_report(report, probe):
    rows = probe_rows(probe)
    content = report.get("result", report).get("content")
    if isinstance(content, list):
        if len(content) != 1 or content[0].get("type") != "text":
            raise ValueError("Expected one MCP text result")
        report = json.loads(content[0]["text"])
    job = report.get("job", report)
    data = job.get("result", job.get("results", job))
    data = data.get("content", data)
    results = []

    def add(stamp, **fields):
        row = dict(**fields, host_wait=stamp, **compare_wait(stamp, rows), **SCOPE)
        results.append(row)
        return row

    if "tick_lateness" in data:
        late = data["tick_lateness"]
        names = ("last_late_wait", "last_skip", "last_playback_skip", "last_audition_skip")
        events = [(source, late.get(source)) for source in names]
        events.extend(("recent_skips", event) for event in late.get("recent_skips", []))
        for source, event in events:
            if not event:
                continue
            skip = source != "last_late_wait"
            wait = (event.get("wait") or {}) if skip else event
            stamp = (wait.get("timer") or {}).get("host_wait")
            # Equal durations can describe different wakes. A cumulative position identifies
            # the latest skip even when an immediate wait never armed a timer.
            through = event.get("through")
            if source == "last_skip" and "recent_skips" in late:
                through = late.get("ticks_skipped")
            same_position = next((r for r in results if through is not None and r.get("through") == through), None)
            same_wait = next((r for r in results if stamp is not None and r["host_wait"] == stamp), None)
            if same_position and stamp is not None and same_position["host_wait"] not in (None, stamp):
                raise ValueError("Conflicting host waits for one MIDI skip position")
            if same_wait and through is not None and same_wait.get("through", through) != through:
                raise ValueError("Conflicting MIDI skip positions for one host wait")
            row = same_position or same_wait
            if row is None:
                row = add(stamp, path="midi", sources=[], after_return_ms=wait.get("after_return_ms"))
            elif stamp is not None:
                # Validate duplicates too. Python compares False equal to 0.
                row.update(host_wait=stamp, **compare_wait(stamp, rows))
            row["sources"].append(source)
            if through is not None:
                row["through"] = through
            if "audition" in wait:
                row["audition"] = wait["audition"]
            if skip:
                row.update(path="midi_skip", places=event["places"])
                for field in ("age_ms", "late_ms", "before_wait", "in_playback"):
                    if field in event:
                        row[field] = event[field]
    elif "read_timing" in data:
        skips = policy_skips(data["read_timing"])
        check_replay_evidence(data["read_timing"], skips, data.get("note_trace") or {})
        for event in skips:
            row = add((event.get("previous_wait") or {}).get("host_wait"), path="policy", read=event["read"],
                      work_us=event["work_us"], wake_delay_us=event["wake_delay_us"])
            row.update(previous_work_fields(event))
            row.update(replay_context(event.get("phase") or {}))
        # Work and skip counters only cover completed reads. Require both
        # counts and an explicit stop before labeling a final timer return.
        done = data["read_timing"].get("reads")
        ticks = data.get("ticks")
        stopped = data.get("stopped")
        terminal = (ticks if type(done) is int and done >= 0 and type(ticks) is int and ticks == done + 1
                    and isinstance(stopped, str) and stopped else None)
        for event, stamp in late_trace_reads(data.get("note_trace") or {}, skips, stopped_read=terminal):
            fields = ("read", "wake_delay_us", "work_us", "after_write_us", "pitch_batch", "pitch_work_us")
            if event["work_us"] is None:
                add(stamp, path="policy_stopped", places=None, **{k: event[k] for k in fields})
            else:
                add(stamp, path="policy_read", **{k: event[k] for k in fields})
        results.sort(key=lambda row: row["read"])
    else:
        raise ValueError("Expected workstation status or a policy result")
    return results


def main():
    scope = " ".join(SCOPE.values())
    parser = argparse.ArgumentParser(description=__doc__, epilog=scope)
    sub = parser.add_subparsers(dest="action", required=True)
    start = sub.add_parser("sample", help="Record timestamps around 3 ms sleeps", epilog=scope)
    start.add_argument("seconds", type=int)
    start.add_argument("output", type=Path)
    compare = sub.add_parser("compare", help="Use files from the same Mac and boot", epilog=scope + " " + PREVIOUS_WORK_SCOPE)
    compare.add_argument("report", type=Path)
    compare.add_argument("probe", type=Path)
    args = parser.parse_args()
    try:
        if args.action == "sample":
            data = sample(args.seconds)
            with args.output.open("x") as f:
                json.dump(data, f, separators=(",", ":"))
        else:
            result = compare_report(json.loads(args.report.read_text()), json.loads(args.probe.read_text()))
            print(json.dumps(result, indent=2))
    except (KeyError, ValueError, TypeError, OSError, AttributeError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
