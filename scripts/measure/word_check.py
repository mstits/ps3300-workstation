"""Prepare a private, two-round word check from paired replay_voice reports.

Only the recorded synth channels enter the page. Use trusted local reports
and verified direct instrument inputs. Files can never prove physical routing.
Keep the answer key and reference phrases with the person running the check.
No audio output, network, ASR, MIDI or capture in this program.
"""
import argparse
import base64
from itertools import combinations
import json
import os
from pathlib import Path
import re
import secrets

import numpy as np
from scipy.signal import correlate, resample_poly

from speech_focus import edits, read


RATE = 48000
DELAY = RATE * 40 // 1000


def check(condition, why):
    if not condition:
        raise ValueError(why)


def load(path):
    return Path(path).read_text(encoding="utf-8")


def create(path, text):
    with os.fdopen(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w", encoding="utf-8") as f:
        f.write(text)


def wav(root, name):
    path = (root / name).resolve(strict=True)
    check(path.is_relative_to(root) and path.suffix.lower() == ".wav"
          and path.is_file() and path.stat().st_size <= 40_000_000,
          "Expected a local WAV in the selected recordings directory")
    rate, x = read(path)
    check(rate <= 384000 and len(x) <= rate * 23 and 0 < np.max(np.abs(x)) < 1,
          "Expected a non-silent, unclipped recording up to 23 seconds")
    return rate, x


def copy_of(x, y):
    # Reject a duplicate, including a rescaled, inverted or delayed digital copy.
    # This cannot detect all bleed, effects or mixed-in microphone signals.
    peak = np.max(np.abs(correlate(x, y, method="fft")))
    return peak >= .98 * np.linalg.norm(x) * np.linalg.norm(y)


def check_replay_coverage(run, rate, samples):
    """Separate policy wakeups from what the replay reader actually received."""
    timing = run.get("read_timing", {})
    if "replay_coverage" not in timing:
        return  # Legacy reports cannot establish reader coverage.
    row = timing["replay_coverage"]
    fields = ("sample_rate", "source_samples", "source_windows", "covered_samples",
              "uncovered_samples", "repeated_windows", "unavailable_windows")
    check(isinstance(row, dict) and all(type(row.get(key)) is int for key in fields),
          "Invalid replay coverage report")
    check(row["sample_rate"] == rate and row["source_samples"] == samples and row["source_windows"] > 0,
          "Replay coverage differs from source or lacks reads")
    check(row["covered_samples"] == samples and row["uncovered_samples"] == 0,
          "Controller samples absent from every analysis window")
    check(row["repeated_windows"] == 0 and row["unavailable_windows"] == 0,
          "Repeated or unavailable controller window")
    if "level" in row or "spectrum" in row:
        for name in ("level", "spectrum"):
            feature = row.get(name)
            check(isinstance(feature, dict) and type(feature.get("window_samples")) is int
                  and feature["window_samples"] > 0 and type(feature.get("uncovered_samples")) is int,
                  f"Invalid {name} coverage report")
            check(feature["uncovered_samples"] == 0, f"Controller samples missing from {name} windows")


def source_file(root, data):
    """The recording a saved report's replay read.

    The replay reports the file's name, so the request says where it lies. An older report holds the
    whole path, and then both must be one file.
    """
    asked = root / data["input"]["file"]
    read = Path(data["job"]["result"]["content"]["replay"]["file"])
    check(asked.resolve().name == read.name if len(read.parts) == 1 else asked.resolve() == (root / read).resolve(),
          "The replay read another file than the request names")
    return asked


def capture(root, report, *, diagnostic_only=False):
    data = json.loads(load(report))
    job, request = data["job"], data["input"]
    result = job["result"]
    run = result["content"]
    replay = run["replay"]
    check(job["tool"] == "run_policy" and job["state"] == "done"
          and result["is_error"] is False and run["stopped"] is None
          and not run.get("mic_missing") and not run.get("panels_off")
          and run["speaker_saver_warnings"] == 0, "Incomplete or interrupted replay")
    policy = request["policy"]
    check(not policy.get("vocoder") and policy["name"] == run["policy"] == replay["factory"]
          and not replay["keys_speak"] and not replay["hold_keys"],
          "Need a matching voice-only controller and custom policy")
    source = source_file(root, data)
    saved = replay["saved"]
    files = saved["files"]
    check(len(files) == 2 and not saved.get("warning"), "Need exactly two clean saved tracks")
    by_role = {f["input"]: f for f in files}
    mic, synth = by_role["replayed voice"], by_role["synth"]
    interrupted = False
    if "input_health" in synth:
        health = synth["input_health"]
        fields = ("stream_errors", "dropped_callbacks", "dropped_frames")
        check(isinstance(health, dict) and health.get("same_stream") is True,
              "The synth input changed during the replay")
        check(all(type(health.get(k)) is int and health[k] >= 0 for k in fields),
              "Invalid synth input counters")
        interrupted = any(health[k] for k in fields)
        check(diagnostic_only or not interrupted, "Interrupted synth input during replay")
    check(not mic.get("warning") and (not synth.get("warning") or diagnostic_only and interrupted),
          "Need exactly two clean saved tracks")
    prefix = root / request["save_wav"]

    def matches(track, ending):
        path = root / track["saved_wav"]
        return (not path.is_symlink() and path.name == prefix.stem + ending
                and path.parent.resolve() == prefix.parent.resolve())

    check(synth["live"] is True and matches(synth, "_synth.wav") and matches(mic, "_mic.wav"),
          "Need the original live synth and controller filenames from the same replay")
    rate, original = wav(root, source)
    mr, controller = wav(root, mic["saved_wav"])
    sr, instrument = wav(root, synth["saved_wav"])
    check(rate == mr == mic["sample_rate"] == replay["sample_rate"] and sr == synth["sample_rate"]
          and rate >= RATE and sr >= RATE, "Need matching declared rates of at least 48 kHz")
    check(1 <= len(original)/rate <= 20 and abs(len(original)/rate - replay["seconds"]) <= .001,
          "Need a complete phrase between 1 and 20 seconds")
    check(abs(len(controller)/mr - len(instrument)/sr) < .001
          and len(controller) >= len(original) + mr * .04,
          "Both recordings must cover the aligned phrase")
    check(np.max(np.abs(controller[:len(original)] - original)) <= 1e-6
          and np.max(np.abs(controller[len(original):])) <= 1e-6,
          "Saved controller does not match its source and silence")
    # Decisions use the native controller length before resampling. An
    # excluded run can still be inspected for the cause of a failure.
    if not diagnostic_only:
        check(not run.get("skipped_reads"), "The policy skipped a read")
        check_replay_coverage(run, rate, len(original))
    ref = resample_poly(original, RATE, rate)
    raw = resample_poly(instrument, RATE, sr)
    check(not copy_of(ref, raw), "Possible controller copy on synth track")
    clip = raw[DELAY:DELAY + len(ref)]
    peak = np.max(np.abs(clip))
    check(len(clip) == len(ref) and 0 < peak < 1, "Invalid aligned return")
    check(not copy_of(ref, clip), "Possible controller copy in the listener excerpt")
    pcm = np.rint(clip * (.25 * 32767 / peak)).astype("<i2")
    return (policy, replay["sensitivity_db"]), ref, pcm


def paired_returns(root, pairs):
    root = root.resolve(strict=True)
    check(2 <= len(pairs) <= 8, "Supply two to eight different phrases")
    references, takes, settings = [], [], None
    for pair in pairs:
        a, b = (capture(root, report) for report in pair)
        check(a[0][0]["name"] != b[0][0]["name"] and a[0][1] == b[0][1],
              "Use two named policies with the same sensitivity")
        check(settings is None or settings == (a[0], b[0]), "Use the same policies in the same order")
        settings = a[0], b[0]
        check(np.array_equal(a[1], b[1]), "Use the same source for both settings")
        check(not any(copy_of(a[1], ref) for ref in references), "Repeated source in first round")
        check(not np.array_equal(a[2], b[2]), "Both conditions contain the same return")
        check(not any(np.array_equal(pcm, previous) for pcm in (a[2], b[2])
                      for old_pair in takes for previous in old_pair), "A reused return belongs to another phrase")
        references.append(a[1])
        takes.append((a[2], b[2]))
    return [s[0]["name"] for s in settings], takes


def listening_page(names, takes, first, *, first_only=False):
    order = list(range(len(takes)))
    random = secrets.SystemRandom()
    random.shuffle(order)
    session = secrets.token_hex(12)
    trials, clips = [], []
    for block in (0, 1):
        for phrase in order:
            condition = first[phrase] ^ block
            token = secrets.token_hex(8)
            trials.append(dict(id=token, phrase=phrase, condition=condition))
            if block and first_only:
                continue
            pcm = takes[phrase][condition]
            clips.append(dict(id=token, pcm=base64.b64encode(pcm.tobytes()).decode("ascii")))
    key = dict(session=session, settings=names, trials=trials)
    data = dict(session=session, clips=clips)
    if first_only:
        data["firstOnly"] = True
    payload = json.dumps(data, separators=(",", ":"))
    html = load(Path(__file__).with_suffix(".html")).replace("@CHECK@", payload)
    return key, html


def prepare(root, pairs, out):
    """One randomized order, then each phrase's other setting in that order."""
    names, takes = paired_returns(root, pairs)
    random = secrets.SystemRandom()
    start = random.randrange(2)
    first = [(i + start) % 2 for i in range(len(pairs))]
    random.shuffle(first)
    key, html = listening_page(names, takes, first)
    # Publish the listener file last. Never reuse an existing folder or file.
    out.mkdir(mode=0o700)
    private = out / "private"
    private.mkdir(mode=0o700)
    create(private / "key.json", json.dumps(key))
    create(out / "listen.html", html)


def tokens(text):
    return re.findall(r"[^\W_]+(?:'[^\W_]+)*", text.casefold().replace("’", "'"))


def verify_phrases(phrases, count):
    check(isinstance(phrases, list) and len(phrases) == count
          and all(isinstance(p, str) and len(p) <= 500 and tokens(p) for p in phrases),
          "Supply one verified reference in the original pair order")
    check(len({tuple(tokens(p)) for p in phrases}) == count, "Use different phrases for a first listen")


def panel(root, pairs, out, phrases):
    """Two independent balanced assignments and their complements. Each listener hears eight takes."""
    verify_phrases(phrases, 8)
    check(len(pairs) == 8, "Supply eight different pairs")
    names, takes = paired_returns(root, pairs)
    # Each clip has the same peak ceiling on entry. Attenuate to the
    # quietest RMS with one fixed gain per clip, preserving its envelope.
    def rms(pcm):
        return float(np.sqrt(np.mean(pcm.astype(float)**2)))
    target = min(rms(x) for pair in takes for x in pair)
    check(target > 0, "No measurable instrument signal")
    matched = [tuple(np.rint(x * (target / rms(x))).astype("<i2") for x in pair) for pair in takes]
    out.mkdir(mode=0o700)
    private = out / "private"
    private.mkdir(mode=0o700)
    keys = []
    for _ in range(2):
        first = [0]*4 + [1]*4
        secrets.SystemRandom().shuffle(first)
        for reverse in (0, 1):
            key, html = listening_page(names, matched, [v ^ reverse for v in first], first_only=True)
            keys.append(key)
            create(out / f"listen-{len(keys)}.html", html)
    create(private / "panel.json", json.dumps(dict(keys=keys, phrases=phrases, rms_pcm=target)))


def score(key, answers, phrases):
    """Compare with a human reference, separating previously heard material."""
    trials, rows = key["trials"], answers["answers"]
    count = len(trials) // 2
    check(2 <= count <= 8 and len(trials) == 2 * count and len(key["settings"]) == 2
          and len(set(key["settings"])) == 2 and len({t["id"] for t in trials}) == len(trials)
          and {t["phrase"] for t in trials[:count]} == set(range(count))
          and all(a["phrase"] == b["phrase"] and {a["condition"], b["condition"]} == {0, 1}
                  for a, b in zip(trials[:count], trials[count:])), "Invalid key for this comparison")
    check(key["session"] == answers["session"] and len(rows) in (count, 2 * count),
          "Need complete rounds from this session")
    verify_phrases(phrases, count)
    result = []
    for i, row in enumerate(rows):
        trial = trials[i]
        check(row["id"] == trial["id"] and isinstance(row["words"], str)
              and len(row["words"]) <= 500 and type(row["interrupted"]) is bool
              and type(row["familiar"]) is bool, "Unexpected answer or order")
        known = rows[i % count]["familiar"]
        group = ("interrupted" if row["interrupted"] else "familiar" if known
                 else "repeat" if i >= count else "first")
        ref = tokens(phrases[trial["phrase"]])
        result.append(dict(phrase=trial["phrase"] + 1, round=i // count + 1, group=group,
                           setting=key["settings"][trial["condition"]],
                           reference_words=len(ref), word_edits=edits(ref, tokens(row["words"]))))
    return result


def panel_result(panel, answers):
    """A blind first pass. Keep incomplete panels out of the decision."""
    keys, phrases = panel["keys"], panel["phrases"]
    verify_phrases(phrases, 8)
    by_id = {a["session"]: a for a in answers}
    check(len(answers) == len(keys) == len(by_id) == 4 and set(by_id) == {k["session"] for k in keys},
          "Need four different listeners from this panel")
    rows = []
    for key in keys:
        response = by_id[key["session"]]
        check(key["settings"] == keys[0]["settings"] and len(response["answers"]) == 8,
              "Need eight first listens per person with the same settings")
        rows.append(sorted(score(key, response, phrases), key=lambda r: r["phrase"]))
    names = keys[0]["settings"]
    check(all(sum(r["setting"] == names[0] for r in listener) == 4 for listener in rows)
          and all(x["setting"] != y["setting"] for a, b in (rows[:2], rows[2:]) for x, y in zip(a, b)),
          "Unbalanced listener assignments")
    excluded = sum(r["group"] != "first" for listener in rows for r in listener)
    if excluded:
        return dict(verdict="incomplete", excluded=excluded)
    # Within each pair, hold responses fixed and enumerate every possible
    # four-of-eight assignment of A to the first listener (B to the other).
    def errors(pair, name):
        return sum(r["word_edits"] for listener in pair for r in listener if r["setting"] == name)
    differences, null = [], []
    for pair in (rows[:2], rows[2:]):
        differences.append(errors(pair, names[0]) - errors(pair, names[1]))
        delta = [x["word_edits"] - y["word_edits"] for x, y in zip(*pair)]
        null.append([sum(d if i in a else -d for i, d in enumerate(delta))
                     for a in combinations(range(8), 4)])
    assignments = len(null[0]) * len(null[1])
    p = sum(x+y >= sum(differences) for x in null[0] for y in null[1]) / assignments
    total = 2 * sum(len(tokens(p)) for p in phrases)
    gain = 100 * sum(differences) / total
    passed = gain >= 15 and min(differences) > 0 and p <= .05
    return dict(settings=names, verdict="word gain" if passed else "inconclusive",
                accuracy_percent=[100 * (total - errors(rows, name)) / total for name in names],
                words_per_setting=total, edits_avoided_by_pair=differences,
                gain_points=gain, one_sided_p=p, assignments=assignments)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    make = sub.add_parser("prepare")
    make.add_argument("--recordings", required=True, type=Path)
    make.add_argument("--pair", metavar=("A", "B"), required=True, action="append", nargs=2, type=Path)
    make.add_argument("--out", type=Path, required=True, help="new private folder")
    make.add_argument("--panel-phrases", type=Path, help="Eight verified phrases for four first-listen pages")
    group = sub.add_parser("panel-result")
    group.add_argument("--panel", type=Path, required=True)
    group.add_argument("--answers", type=Path, nargs=4, required=True)
    group.add_argument("--out", type=Path, required=True)
    grade = sub.add_parser("score")
    for name in ("key", "answers", "phrases", "out"):
        grade.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.action == "panel-result":
            result = panel_result(json.loads(load(args.panel)), [json.loads(load(f)) for f in args.answers])
            create(args.out, json.dumps(result, indent=2))
        elif args.action == "prepare" and args.panel_phrases:
            panel(args.recordings, args.pair, args.out, json.loads(load(args.panel_phrases)))
        elif args.action == "prepare":
            prepare(args.recordings, args.pair, args.out)
        else:
            rows = score(*(json.loads(load(p)) for p in (args.key, args.answers, args.phrases)))
            create(args.out, json.dumps(rows, indent=2))
    except (KeyError, TypeError, ValueError, OSError, AttributeError, IndexError) as e:
        parser.error(f"Word check refused. Check the inputs. {e}")


if __name__ == "__main__":
    main()
