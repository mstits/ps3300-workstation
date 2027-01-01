"""Inspect individual bright sounds in a saved replay. Offline diagnostics only.

The audio is the direct mixed return. An accepted CC says what the port
took. It cannot establish a panel's acoustic contribution or device latency.
With --releases, each panel's previous_note_off is the last accepted
release before the burst on the estimated source clock, or null if absent.
It tells us neither the pitch decision nor when the sound stopped.
"""
import argparse
import json
from pathlib import Path
from statistics import median

import numpy as np

import speech_return as sr
from speech_return import bursts
from speech_trial import check_wire, wire_evidence
from word_check import capture, check, load, source_file


def policy_origin(trace, messages):
    """Locate policy start on the port clock using independent note receipts."""
    by_number = {m["number"]: m for m in messages}
    check(len(by_number) == len(messages), "Repeated message number")
    anchors = {}
    for frame in trace["reads"]:
        for n in frame["notes"]:
            if n["dispatch"] != "accepted":
                continue
            number = n["message"]
            check(number in by_number and number not in anchors, "Unmatched receipt")
            m = by_number[number]
            status, key, value = bytes.fromhex(m["bytes"])
            kind, code = ("note_on", 0x90) if n["velocity"] else ("note_off", 0x80)
            check(m["kind"] == kind and status == code + n["channel"] - 1
                  and key == n["note"] and value == n["velocity"], "Different note at receipt")
            anchors[number] = m["at_ms"] - n["sent_us"]/1000
    check(len(anchors) >= 2 and np.ptp(list(anchors.values())) <= .005, "Need two matching port anchors")
    return median(anchors.values())


def time_base(trace, messages):
    """Locate source zero approximately. Refuse ambiguous or drifting clocks."""
    origin = policy_origin(trace, messages)
    offsets = [s["read_us"]/1000 - (s["sample"]+1)*1000/trace["sample_rate"]
               for s in trace["start_decisions"] if s["sample"] is not None]
    check(len(offsets) >= 2 and np.ptp(offsets) <= sr.STEP_MS, "Unstable source cursor")
    return origin + median(offsets), float(np.ptp(offsets))


def attack_details(trace, messages, channel, rate, epoch, span):
    """Match the optional second window to the independent send log.

    A policy request, a value seen in the editor and a port write can be
    different. Keep them separate even when all three numbers agree.
    """
    start, end = span
    stop = end + 30
    if not trace or start < trace["from_ms"] or stop > trace["from_ms"] + trace["window_ms"]:
        return None
    rows = trace["reads"]
    check(trace["same_route"] and trace["global_channel"] == channel and
          trace["sample_rate"] == rate and not trace["messages_lost"] and
          not trace["dropped_reads"] and not trace["dropped_sends"] and rows,
          "Incomplete attack trace or different route")
    check(all(b["read"] == a["read"]+1 and b["sample"] > a["sample"] and b["read_us"] > a["read_us"]
              for a, b in zip(rows, rows[1:])), "Missing or reordered attack reads")
    first, until = rows[0]["read_us"], trace["sends_until_us"]
    check(until > rows[-1]["read_us"], "Missing attack tail")
    sent = trace["sends"]
    # Message numbers identify the writes. A conservative tolerance covers
    # rounding at the two endpoints. Never invent a missing port write.
    observed = {m["number"]: m for m in messages if m["kind"] == "cc"
                and bytes.fromhex(m["bytes"])[:2] == bytes([0xb0 + channel-1, 24])}
    ids = [s["message"] for s in sent]
    check(ids == sorted(set(ids)), "Duplicate or reordered attack sends")
    for s in sent:
        m = observed.get(s["message"])
        check(m and first <= s["sent_us"] < until and m["outcome"] == s["dispatch"] == "accepted"
              and bytes.fromhex(m["bytes"])[2] == s["value"]
              and abs(m["at_ms"] - epoch - s["sent_us"]/1000) <= .005, "Different CC24 at receipt")
    check(all(n in ids for n, m in observed.items()
              if first/1000+.005 < m["at_ms"]-epoch < until/1000-.005), "Missing CC24 receipt")
    inside = [r for r in rows if start*rate <= r["sample"]*1000 < stop*rate]
    after = next((r for r in rows if r["sample"]*1000 >= stop*rate), None)
    if not inside or not after:
        return None
    check(all(r["read_ok"] for r in inside), "Unavailable replay window")
    values = [r["right_request"] for r in inside if r["right_request"] is not None]
    accepted = [s["value"] for s in sent if inside[0]["read_us"] <= s["sent_us"] < after["read_us"]]
    return dict(peak_request=max(values, default=None), accepted=accepted, reads=inside)


def event(span, controls, power):
    """Compare the last mixer state and following 30 ms with the return through 100 ms."""
    start, end = span
    prior = next((v for t, c, v in reversed(controls) if t < start and c == 24), None)
    inside = [(t, c, v) for t, c, v in controls if start <= t < end + 30]
    level, when = prior, None
    for t, cc, v in inside:
        # A first write inside the window cannot tell us how loud the
        # channel was before that write. Preserve the unknown peak.
        if cc == 24 and level is not None and v > level:
            level, when = v, t
    first, last = start//sr.STEP_MS, (end-20+100)//sr.STEP_MS
    check(0 <= first <= last < len(power), "Incomplete return around event")
    peak = first + int(np.argmax(power[first:last+1]))
    return dict(source_ms=span, right_initial=prior, right_peak=level,
                right_peak_send_ms=None if when is None else round(when, 2),
                resonator_writes=sum(cc in (51, 52, 53) for _, cc, _ in inside),
                return_peak_ms=peak*sr.STEP_MS+10,
                return_peak_dbfs=round(10*np.log10(max(power[peak], 1e-12)), 2))


def balance_db(data, span, delay):
    """Power from 5 to 7.9 kHz over 3 to 5 kHz in the source-defined frames at 24 kHz."""
    power = sr.burst_power(data, span, delay)
    # 50 Hz bins. Sum energy before taking the ratio, including the last frame.
    low, high = power[60:100].sum(), power[100:158].sum()
    if min(low, high) <= 0:
        return None
    return float(10*(np.log10(high)-np.log10(low)))


def release_history(messages, window, origin):
    """Use the complete, ordered port log after check_wire has checked ownership."""
    history = {"LEFT": [], "CENTER": []}
    kinds = {0x90: "note_on", 0x80: "note_off", 0xb0: "cc"}
    previous = None
    for m in messages:
        number = m["number"]
        check(type(number) is int and number >= 0 and (previous is None or number == previous + 1),
              "Missing or reordered port message")
        previous = number
        check(np.isfinite(m["at_ms"]) and window["from_ms"] <= m["at_ms"] <= window["to_ms"],
              "Port time outside send log")
        # check_wire matches starts and releases by channel and key. Check
        # the status too, including sends beyond the numbered detail trace.
        raw = bytes.fromhex(m["bytes"]) if m["bytes"] is not None else b""
        kind = kinds.get(raw[0] & 0xf0) if raw else None
        if kind is None:
            check(m["kind"] not in kinds.values(), "Missing note or CC status")
            continue
        status, key, value = raw
        check(m["kind"] == kind and key < 128 and value < 128 and m.get("length", 3) == 3,
              "Invalid port message bytes")
        if kind == "note_off":
            check(value == 0, "Unexpected replay note-off velocity")
            if status in (0x80, 0x81):
                panel = "LEFT" if status == 0x80 else "CENTER"
                # Compare and report at the send log's microsecond precision.
                # Subtraction can put an exact onset just below the boundary.
                history[panel].append((round(m["at_ms"] - origin, 3), key))
    return history


def inspect(root, report, wire, *, balance=False, releases=False):
    root = root.resolve(strict=True)
    # Keep device interruptions visible alongside controller timing.
    # Measure the direct WAV, never the normalized listening excerpt.
    capture(root, report, diagnostic_only=True)
    recording = source_file(root, json.loads(load(report)))
    run, log = wire_evidence(report, wire)
    check_wire(run, log)
    trace = run["note_trace"]
    check(trace["sample_rate"] == run["replay"]["sample_rate"] and
          not trace["dropped_reads"] and not trace["dropped_notes"], "Incomplete detail trace")
    messages = [dict(zip(log["message_columns"], row, strict=True)) for row in log["messages"]]
    check(all(a["at_ms"] <= b["at_ms"] for a, b in zip(messages, messages[1:])), "Reordered port log")
    origin, spread = time_base(trace, messages)
    controls = []
    for m in messages:
        if m["kind"] != "cc":
            continue
        status, cc, v = bytes.fromhex(m["bytes"])
        if cc == 24:
            check(status == 0xb0 + log["global_channel"] - 1, "Unexpected mixer channel")
        elif status != 0xb2 or cc not in (51, 52, 53):
            continue
        controls.append((m["at_ms"] - origin, cc, v))
    files = run["replay"]["saved"]["files"]
    synth = next(f for f in files if f["input"] == "synth")
    bright = sr.high_band(recording)[:-sr.LIMIT]
    power = sr.high_power(sr.samples(root / synth["saved_wav"], sr.RATE))
    events = [event(span, controls, power) for span in bursts(bright)]
    if releases:
        history = release_history(messages, log["window"], origin)
        for row in events:
            start = row["source_ms"][0]
            row["previous_note_off"] = {
                panel: next((dict(key=key, source_ms=t)
                             for t, key in reversed(sends) if t < start), None)
                for panel, sends in history.items()}
    if balance:
        source = sr.samples(recording, 24000, min_rate=24000)
        mixed = sr.samples(root / synth["saved_wav"], 24000, min_rate=24000)
        for row in events:
            span = row["source_ms"]
            row["balance_db"] = dict(source=balance_db(source, span, 0),
                                     mixed_by_delay_ms={str(ms): balance_db(mixed, span, ms)
                                                        for ms in (25, 40, 55)})
    if "attack_trace" in run:
        epoch = policy_origin(trace, messages)
        for row in events:
            row["attack"] = attack_details(run["attack_trace"], messages, log["global_channel"],
                                           trace["sample_rate"], epoch, row["source_ms"])
    return dict(diagnostic_only=True, skipped_reads=run["skipped_reads"], late_ticks=run["late_ticks"],
                input_health=synth.get("input_health"),
                device=synth["device"], cursor_spread_ms=round(spread, 3),
                events=events)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recordings", type=Path)
    parser.add_argument("report", type=Path)
    parser.add_argument("wire", type=Path)
    parser.add_argument("--balance", action="store_true",
                        help="Compare power from 5 to 7.9 kHz with 3 to 5 kHz at fixed delays. Requires at least 24 kHz.")
    parser.add_argument("--releases", action="store_true",
                        help="Show the last LEFT and CENTER note-offs before each source burst.")
    args = parser.parse_args()
    try:
        result = inspect(args.recordings, args.report, args.wire, balance=args.balance, releases=args.releases)
        print(json.dumps(result, indent=2, allow_nan=False))
    except (OSError, ValueError, TypeError, KeyError, ZeroDivisionError) as exc:
        parser.error(str(exc))
