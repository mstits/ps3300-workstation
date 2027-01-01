"""Compare Quick and narrow RIGHT on the frozen M03 phrase, offline in A B B A order.

Only trusted local replay reports and matching isolated port logs. Measure
direct mixed returns. No word score, audio output, network or device access.
"""
import argparse
import json
import math
from pathlib import Path
import struct

from right_events import balance_db, release_history, time_base
from speech_return import STEP_MS, burst_power, samples
from speech_trial import check_wire, probe, take, wire_evidence
from word_check import check, load, source_file

# SHA-256 of the existing controller's decoded 48 kHz samples (speech_trial.take).
M03 = "0ad68cb08c76d0638c183fee78fe68ed12c12ceebb8bf9e67d1778adccc31eb0"
WINDOWS = ((3675, 3810), (7955, 8020), (8620, 8670))
RIGHT, LEVEL = (0xb2, 53), (0xb0, 24)


def candidate():
    policy = probe("quick-speech")
    rule, = [r for r in policy["rules"] if r["id"] == "p3_hiss_3"]
    rule.update(input="voice_hf_balance_db",
                map={"kind": "linear", "from": [-6, 18], "to": [.83377860, .93945879]})
    return policy


def policy_key(policy):
    # Compare a JSON 18, 18.0 and a round-tripped f32 at policy precision.
    # Bytes keep booleans distinct from numeric 0 and 1.
    def number(token):
        return struct.pack("<f", float(token))
    return json.loads(json.dumps(policy, allow_nan=False), parse_int=number, parse_float=number)


def validate(takes):
    # speech_trial.validate allows one changed scalar. This test replaces
    # input and map together, so freeze the complete pair instead.
    a, b = probe("quick-speech"), candidate()
    for t, expected in zip(takes, (a, b, b, a), strict=True):
        check(policy_key(t.policy) == policy_key(expected),
              "Expected exactly Quick, narrow RIGHT, narrow RIGHT, Quick")
        check(t.source == M03 and math.isfinite(t.gain) and t.device == "microAUDIO 722",
              "Expected the M03 reference and the reviewed microAUDIO 722 input")
    # Ten seconds of source plus the replay's one-second release tail.
    check(all(x.start + 11 <= y.start for x, y in zip(takes, takes[1:])), "Overlapping or unordered runs")
    check(len({t.sample for t in takes}) == len({t.file.resolve() for t in takes}) == 4,
          "Duplicate synth audio")
    check(len({(t.device, t.gain) for t in takes}) == 1, "Input or sensitivity changed")


def controls(run, log, policy):
    """Require a complete performance and identify other controls in each window."""
    check(run["stopped"] is None and run["key_presses"] == run["updates"] == 0
          and all(run[name] is None for name in ("character", "push", "echo", "key_voice"))
          and run["skipped_reads"] == run["late_ticks"] == 0, "Interrupted or changed performance")
    timing = run["read_timing"]
    coverage = timing.get("replay_coverage") or {}
    # take() has checked every coverage counter. Do not accept legacy omissions.
    check("level" in coverage and "spectrum" in coverage and timing["reads"] == run["ticks"] > 0
          and timing["skip_events"] == timing["skipped_during_work"] == 0, "Incomplete controller evidence")
    trace = run["note_trace"]
    check(trace["sample_rate"] == run["replay"]["sample_rate"] == 48000
          and not trace["dropped_reads"] and not trace["dropped_notes"]
          and all(r["write"] in ("none", "accepted") and r["skipped_at_wake"] == r["skipped_in_work"] == 0
                  and all(n["dispatch"] == "accepted" for n in r["notes"]) for r in trace["reads"])
          and not run["notes"]["most_left_out_by_the_cap"] and log["global_channel"] == 1,
          "Incomplete note trace or unexpected channel")
    check_wire(run, log)
    held = policy["held_notes"]
    restored = run["restored"]
    check(restored["when"] == "as the run stopped" and not restored["kept"] and not restored["pots_kept"]
          and run["notes"]["sounding"] == len(held["keys"])
          and sorted((n["panel"], n["note"]) for n in restored["notes_released"])
          == [(3, k) for k in held["keys"]], "Incomplete restoration")
    rows = [dict(zip(log["message_columns"], r, strict=True)) for r in log["messages"]]
    check(all(x["at_ms"] <= y["at_ms"] for x, y in zip(rows, rows[1:])), "Reordered sends")
    zero, _ = time_base(trace, rows)
    release_history(rows, log["window"], zero)  # Checks message numbers, times, statuses and data.
    first = next(i for i, row in enumerate(rows) if row["kind"] == "note_on")
    last = max(i for i, row in enumerate(rows) if row["kind"] == "note_off")
    check(all(r["kind"] in ("cc", "note_on", "note_off") for r in rows[first:last]),
          "Other traffic during replay")
    check(all(bytes.fromhex(r["bytes"])[1] < 120 for r in rows[first:last] if r["kind"] == "cc"),
          "Channel mode changed during replay")
    events = [(round(r["at_ms"] - zero, 3), *bytes.fromhex(r["bytes"])) for r in rows
              if r["kind"] in ("cc", "note_on", "note_off")]
    starts = [(k, v) for _, s, k, v in events if s == 0x92]
    check(sorted(starts) == [(k, held["velocity"]) for k in held["keys"]]
          and all(t < WINDOWS[0][0] for t, s, _, _ in events if s == 0x92)
          and all(t > WINDOWS[-1][1] + 55 for t, s, _, _ in events if s == 0x82),
          "Unexpected or interrupted RIGHT carrier")
    release = max(i for i, (_, s, _, _) in enumerate(events) if s == 0x82)
    writes = [v for _, s, k, v in events[:release] if (s, k) == RIGHT]
    restored_cc = [v for _, s, k, v in events[release:] if (s, k) == RIGHT]
    rule, = [r for r in run["rules"] if r["id"] == "p3_hiss_3"]
    expected, = [r for r in policy["rules"] if r["id"] == rule["id"]]
    output, = rule["outputs"]
    check(rule["input"] == expected["input"] and output["output"] == "P3 reso_3"
          and len(set(writes)) > 1 and (len(writes), writes[-1]) == (output["ccs_sent"], output["last_cc"]),
          "RIGHT CC53 does not match the rule decisions")
    put, = [c for c in restored["put_back"] if c["field"] == "panel_3.reso_3"]
    check(put["left_at_cc"] == writes[-1] and restored_cc == [put["put_back_cc"]],
          "Missing RIGHT CC53 restoration at the port")
    return [state(events, start, end) for start, end in WINDOWS]


def state(events, start, end):
    """Include controls and held keys carried into the window, then ordered changes."""
    before, during = {}, []
    for t, status, key, value in events:
        if t >= end + 55:
            break
        if t < start:
            if status < 0x90:  # release its corresponding note-on
                before.pop((status + 0x10, key), None)
            else:
                before[status, key] = value
        else:
            during.append(((status, key), value, t))
    check(LEVEL in before and RIGHT in before, "Unknown initial RIGHT state")
    # Match audible commands on the same 1 ms grid as the archived probe.
    current, index, target = {LEVEL: before[LEVEL], RIGHT: before.pop(RIGHT)}, 0, {}
    for ms in range(start, end):
        while index < len(during) and during[index][2] <= ms:
            address, value, _ = during[index]
            current[address] = value
            index += 1
        if current[LEVEL] >= 7:
            target[ms] = current[RIGHT]
    check(target, "Weak RIGHT opening")
    return target, (before, [(a, v, t) for a, v, t in during if a != RIGHT])


def powers(data, span, lag):
    power = burst_power(data, span, lag)
    return power[60:100].sum(), power[100:158].sum()


def contrasts(source, returns):
    def gaps(data, lag):
        if lag:
            quiet = powers(data, (10500, 10900), 0)
            for span in WINDOWS:
                check(all(signal > max(1e-9, 4*noise)
                          for signal, noise in zip(powers(data, span, lag), quiet)),
                      f"Weak band at {span[0]} ms, {lag} ms delay")
        values = [balance_db(data, span, lag) for span in WINDOWS]
        check(all(v is not None and math.isfinite(v) for v in values), "Missing band power")
        return [v - values[0] for v in values[1:]]

    target = gaps(source, 0)
    rows = []
    for lag in (25, 40, 55):
        measured = [gaps(data, lag) for data in returns]
        errors = [[abs(x - y) for x, y in zip(row, target)] for row in measured]
        gain = [[x - y for x, y in zip(errors[i], errors[j])] for i, j in [(0, 1), (3, 2)]]
        rows.append(dict(lag_ms=lag, source_db=target, abba_db=measured, error_reduction_db=gain))
    return rows


def compare(root, reports, logs):
    root = root.resolve(strict=True)
    takes = [take(root, path) for path in reports]
    validate(takes)
    conditions, traces = set(), []
    for path, log, t in zip(reports, logs, takes, strict=True):
        run, wire = wire_evidence(path, log)
        source = source_file(root, json.loads(load(path)))
        synth, = [s for s in run["replay"]["saved"]["files"] if s["input"] == "synth"]
        check("input_health" in synth, "Missing synth input health")
        channel = synth.get("channel")
        check(type(channel) is int and channel > 0, "Missing or invalid direct input channel")
        trim = run["input_trim_db"]
        check(type(trim) in (float, int) and math.isfinite(trim), "Invalid input trim")
        conditions.add((source.resolve(), synth["sample_rate"], channel, trim))
        traces.append(controls(run, wire, t.policy))
    check(len(conditions) == 1, "Source or input format changed")
    for i, j in [(0, 1), (3, 2)]:
        for span, (a, (a0, after)), (b, (b0, trial)) in zip(WINDOWS, traces[i], traces[j], strict=True):
            check(a0 == b0 and len(after) == len(trial)
                  and all(x[:2] == y[:2] and abs(x[2]-y[2]) <= STEP_MS for x, y in zip(after, trial)),
                  f"Other controls or notes differ at {span[0]} ms")
            check(any(a[t] != b[t] for t in a.keys() & b.keys()),
                  f"No change in RIGHT CC53 while open at {span[0]} ms")
    direct = [samples(t.file, 24000) for t in takes]
    return dict(source_windows_ms=WINDOWS, pairs=["A1 vs B1", "A2 vs B2"],
                contrast=contrasts(samples(source, 24000), direct))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recordings", type=Path)
    parser.add_argument("reports", type=Path, nargs=4, metavar="REPORT")
    parser.add_argument("--wire", type=Path, nargs=4, required=True, metavar="SEND_LOG")
    args = parser.parse_args()
    try:
        print(json.dumps(compare(args.recordings, args.reports, args.wire), indent=2, allow_nan=False))
    except (OSError, ValueError, TypeError, KeyError, IndexError, ZeroDivisionError, OverflowError) as exc:
        parser.error(str(exc))
