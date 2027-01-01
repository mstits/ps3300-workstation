"""Combine five interleaved PS-3300 measure passes offline. Never open a device."""
import argparse
import json
import math
import statistics
from pathlib import Path


def build(folder, patch, date):
    panels, source = [], None
    for panel in range(1, 4):
        observations, references, seen = {}, [], set()
        anchors = []
        offset = None
        for cycle in range(1, 6):
            take = json.loads((folder / f"pass{cycle}-{panel}.json").read_text())
            source = source or take["input"]
            if offset is None:
                offset = take["expect_offset_semitones"]
            if (take["panel"] != panel or take["input"] != source
                    or take["expect_offset_semitones"] != offset
                    or take["level_guard"]["watching"] is not True
                    or take["notes"][0]["key"] != 60):
                raise ValueError("Inconsistent source, range, guard or anchor")
            for n, note in enumerate(take["notes"]):
                key = note["key"]
                if (key in seen and n) or not 48 <= key <= 96:
                    raise ValueError("Duplicate or out-of-range key")
                seen.add(key)
                result = note["measured"]
                if result["verdict"] != "ok" and n:
                    retry = folder / f"{panel}-{key}-retry.json"
                    if retry.exists():
                        new = json.loads(retry.read_text())
                        if (new["input"] != source or new["panel"] != panel
                                or new["expect_offset_semitones"] != offset
                                or new["level_guard"]["watching"] is not True
                                or [x["key"] for x in new["notes"]] != [key]):
                            raise ValueError("Retry does not match source")
                        result = new["notes"][0]["measured"]
                if result["verdict"] != "ok":
                    if n == 0:
                        raise ValueError("Invalid anchor")
                    continue
                row = [result[k] for k in ("cents_off", "measured_hz", "level_dbfs", "attack_ms")]
                if (result["expected_midi"] != key + offset or not all(map(math.isfinite, row))
                        or abs(row[0]) > 100 or not -120 <= row[2] <= 0 or not 0 <= row[3] <= 3000):
                    raise ValueError("Invalid observation")
                hz = 440 * 2 ** ((key + offset - 69 + row[0] / 100) / 12)
                if abs(hz - row[1]) > 0.2:
                    raise ValueError("Frequency inconsistent with pitch")
                observations[key] = row
                if n == 0:
                    if references and take["started"] <= references[-1][0]:
                        raise ValueError("Unordered references")
                    references.append([take["started"], row[0]])
                    anchors.append(row)
        if len(seen) != 49:
            raise ValueError("Incomplete scan")
        median = statistics.median(c for _, c in references)
        # Keep a real anchor take, including its own level and attack.
        observations[60] = next(row for row in anchors if row[0] == median)
        panels.append(dict(offset=offset, references=references,
                           keys=[observations.get(k) for k in range(48, 97)]))
    return dict(version=1, date=date, patch=patch, panels=panels)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--patch", required=True)
    parser.add_argument("--date", required=True)
    args = parser.parse_args()
    data = build(args.folder, args.patch, args.date)
    payload = json.dumps(data, allow_nan=False, indent=1)
    with args.output.open("x") as out:
        out.write(payload)
