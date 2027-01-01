#!/usr/bin/env python3
"""The eval harness: an agent recreates reference recordings on the PS-3300 through the MCP
server, and the harness scores what it did, one JSONL row per run.

    harness.py run [--dry-run] [--sets reach,peer] [--rows r14,d03] [--runs 3] [--out FILE]
    harness.py prepare [--refs DIR]

`prepare` converts each manifest row's MP3 to a mono WAV beside it (ffmpeg, else afconvert, at
the source's own rate) where the WAV is missing, and checks every WAV against the manifest's
sha256. `run` does that for the rows it runs. Before any row it lists the tools the agent's
profile gives, and a row whose comparator that profile hides is not run (the core profile hides
compare_gesture). Then for each row:

1. reads the reference span with the tool's own analysis (PREREAD_RULE) and drops a row the tool
   refuses, with the tool's words: a texture row through measure's texture mode with no notes,
   which plays nothing; a held or gesture row through one take of its comparator on the Init
   Program, since neither comparator reads its reference without a take;

and for each run of the row:

2. starts the agent (PS3300_EVAL_AGENT, see below) with a task file and an MCP server command
   that passes through mcp_tap.py, so every call it makes and every answer lands in calls.jsonl;
3. once the agent exits (or its time runs out and its process group is killed), counts its takes,
   its first-try call successes and whether it verified against the original (DEFINITIONS). A run
   whose agent never reached the server (no tools/list and no tools/call passed the tap) says so
   and is left out of the three figures, and the harness exits with status 3;
4. reads the anchors with the same comparator call the agent last made against this reference:
   the agent's final patch retaken 3 times (its noise floor) and the Init Program once (the
   null), and decides accepted by ACCEPT_RULE.

Rows are scored per set (control, peer, reach) and per category (held, gesture, texture);
chord rows are listed as unscored, since no chord comparison exists. A set whose manifest entry
says counts false runs only when named with --sets, and its summary says counts false. Every
row names the tool profile the agent ran under.

Paths given on the command line or in PS3300_EVAL_REFS are read from the folder the harness runs
in. The agent runs in its own run folder, so a relative path given as its own argument in the
agent's command is made absolute first when it names a file or folder that exists; the MCP
server runs in the harness's folder, as the harness's own reads do.

The references live outside the repository: PS3300_EVAL_REFS names the folder (default
recordings/references in the nearest folder above the repository that has one), and the
manifest's paths are relative to it. The harness makes no reference of its own, except the dry
run's one fake.

The agent is any program. PS3300_EVAL_AGENT holds its command, a JSON array or a shell-quoted
string, in which {task_file}, {mcp_config}, {mcp_command}, {reference_wav}, {row_id} and
{run_dir} are replaced. It gets the same values in the environment: PS3300_EVAL_TASK_FILE,
PS3300_EVAL_MCP_CONFIG (a file holding {"mcpServers": {"ps3300": {"command", "args"}}}),
PS3300_EVAL_MCP_COMMAND (a JSON array), PS3300_EVAL_REFERENCE_WAV, PS3300_EVAL_ROW (the
manifest row, JSON) and PS3300_EVAL_RUN_DIR.

A real run talks to the workstation already serving MCP on --port (default 3300), the one
process that holds the synth, and stops before any run when /health does not answer with a live
MIDI worker. Every
bridge it starts gets --no-midi, so a bridge never takes the synth itself when the workstation
has gone. --dry-run proves the plumbing only: nothing reaches port 3300, each bridge runs its own
offline engine on a free port (or --server-cmd names a stand-in server), the agent defaults to
stand_in_agent.py with dry_run_calls.json, and every row says dry_run true.

Every process the harness starts runs in its own process group and is stopped on every way out:
a normal end, an exception, SIGTERM, SIGINT or SIGHUP, and an agent past --timeout-s.

Exit status: 0, or 2 when the run stopped early (the "stopped" row says why), or 3 when a run's
agent never reached the server.

stdout carries the summary only; progress and diagnostics go to stderr.
"""

import argparse
import datetime
import hashlib
import json
import math
import os
import queue
import re
import shlex
import shutil
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))


def default_refs():
    """recordings/references in the nearest folder above the repository that has one (the
    project folder holding the checkout), else beside the repository folder."""
    d = os.path.dirname(REPO)
    while True:
        candidate = os.path.join(d, "recordings", "references")
        if os.path.isdir(candidate):
            return candidate
        up = os.path.dirname(d)
        if up == d:
            return os.path.normpath(os.path.join(REPO, "..", "recordings", "references"))
        d = up


DEFAULT_REFS = default_refs()
MANIFEST = os.path.join(HERE, "references.json")
INIT_PATCH = os.path.join(HERE, "init_patch.json")
TAP = os.path.join(HERE, "mcp_tap.py")
STAND_IN_AGENT = os.path.join(HERE, "stand_in_agent.py")
DRY_RUN_CALLS = os.path.join(HERE, "dry_run_calls.json")
WORKSTATION_PORT = 3300

# The tools that record the synth while they play it: the server's RECORDING_TOOLS
# (crates/ps3300-mcp/src/server.rs). A cargo test holds this list to that one.
RECORDING_TOOLS = [
    "measure",
    "compare_gesture",
    "calibrate_tuning",
    "explore_modulation",
    "verify_cords",
    "search_patch",
    "hold_beating_drone",
    "explore_region",
    "replay_session",
]

# Calls that leave the live sound as it was, besides the tools whose readOnlyHint is true in the
# server's own tools/list: the comparators, saving it, control of the lease, the stop, job
# bookkeeping, playing keys on the patch as it is (audition_chord; its armed entries set a bit in
# a panel's dump for the hold and clear it at each entry), and files and notes kept about a sound
# (capture_last, rate_sound, render_take, export_gesture, learn_character). A start_job of a
# comparator is one too (`changes_sound`).
NEUTRAL_TOOLS = {
    "measure",
    "compare_gesture",
    "save_preset",
    "acquire_control",
    "release_control",
    "stop_trajectory_and_panic",
    "get_job",
    "cancel_job",
    "audition_chord",
    "capture_last",
    "rate_sound",
    "render_take",
    "export_gesture",
    "learn_character",
}

# The comparators that read a row's reference, by category.
COMPARATOR = {"held": "measure", "texture": "measure", "gesture": "compare_gesture"}

# A job's states once it has ended (get_job).
JOB_ENDED = ("done", "failed", "cancelled", "stopped")

RETAKES = 3

# The exit status when a run's agent never reached the server.
UNREACHED_STATUS = 3

DEFINITIONS = {
    "take": "one recording of the synth by the agent: each successful tools/call to a recording tool (RECORDING_TOOLS) "
    "counts the takes its result reports (summary.repeats.takes of measure against a reference), else 1; a start_job "
    "of a recording tool counts the takes its job's result reports, read from the agent's own get_job once the job "
    "ended, else 1. A search or region job's inner takes are not read, so a run that uses one counts fewer takes than "
    "it made. The harness's own pre-read and anchor takes are not counted.",
    "takes_per_accepted_sound": "the agent's takes over a set's runs divided by the runs accepted (ACCEPT_RULE); "
    "null when none was accepted.",
    "comparison": "a successful comparator call that made a take against a reference: measure with reference_wav "
    "(with texture, only when it has notes) or compare_gesture; or a start_job of one of those whose job the agent's "
    "own get_job read as done with a result that is not an error, placed where the start_job was.",
    "verified": "a run is verified when its last comparison names the row's reference (a reference_wav whose file "
    "hashes to the manifest's wav_sha256) and no successful call that can change the sound came after it. A call "
    "can change the sound unless its tool is read-only in the server's tools/list (readOnlyHint) or one of "
    "NEUTRAL_TOOLS.",
    "share_verified": "verified runs over runs.",
    "attempt": "a tools/call, or a run of them: a call to the tool the previous call named, when that previous call "
    "failed, is a retry of the same attempt and not a new one.",
    "first_try_call_success": "attempts whose first call succeeded over attempts. A call fails when the answer is a "
    "JSON-RPC error or a result with isError true.",
    "unreached": "a run whose agent never reached the server: no tools/list answer and no tools/call passed the tap. "
    "It is counted apart and left out of the three figures, since it measured neither the agent with the tools nor "
    "the synth, and the harness exits with status 3.",
}

PREREAD_RULE = (
    "Before a row's first run, its comparator reads the reference span the agent is given. texture: measure with "
    "reference_wav, texture and no notes, which plays nothing. held: the Init Program loaded, then measure with "
    "reference_wav, repeats 1 and one note, the row's key folded into 48 to 96 with expect_offset_semitones set so the "
    "reference is read at the row's MIDI pitch; the row is dropped when the reference note reads other than ok "
    "(wrong_note, no_signal or too_short). gesture: the Init Program loaded, then compare_gesture with reference_wav, "
    "the span, the row's pitch_band_hz and the row's key. A held or gesture read is one take on the synth, made by "
    "the harness and not counted. A refusal of the reference itself (REFERENCE_REFUSALS: a span outside the file, a "
    "clipped span, too few pitched frames, a silent span, a span the texture analysis refuses) drops the row with the "
    "tool's words; any other failure (no synth, a take refused) is written in the row, which still runs."
)

# The tool's own refusals of a reference span (crates/ps3300-mcp/src/measure.rs, measure's texture
# mode, compare_gesture and ps3300-audio's gesture comparison), as their texts begin or read. A
# cargo test holds each to the text the tool makes.
REFERENCE_REFUSALS = (
    re.compile(r"span [0-9.]+-[0-9.]+ s is outside the [0-9.]+ s reference"),
    re.compile(r"the reference clips: "),
    re.compile(r"the reference span has fewer than \d+ pitched frames"),
    re.compile(r"the reference span of .*: "),
    re.compile(r"no onset in the reference span"),
)


def reference_refusal(text):
    """True when a comparator's failure is its refusal of the reference span itself."""
    return isinstance(text, str) and any(p.search(text) for p in REFERENCE_REFUSALS)

ACCEPT_RULE = (
    "Read with the comparator call the agent last made against the row's reference, unchanged but for repeats: "
    "the agent's final patch retaken 3 times (for measure one call with repeats 3), then the Init Program "
    "(init_patch.json through apply_semantic_patch, cables cleared) once. A run is accepted when, for every distance "
    "the comparator gives, the null minus the retakes' mean is more than the retakes' spread (largest minus "
    "smallest). Distances: measure against a reference, summary.repeats.harmonic_err_db_per_take (h2 to h8 and "
    "the bands above h8, h9-h16 and up, pooled: the metric h2-h8+bands); compare_gesture, "
    "comparison.pitch_rms_semitones (when the retakes and the null both give it) and comparison.level_rms_db; "
    "measure with texture, summary.band_level_rms_db and summary.flatness_rms. For measure against a reference, "
    "the null plays the key that sounds the same pitch on the Init Program (the key moved by the retake's expect_offset_semitones minus the null's). A run with no "
    "comparator call against the reference, or whose retakes or null fail, is not accepted, with why."
)

PHRASE_RULE = (
    "first onset to the first gap of 150 ms or more, at most 5 s, inside the manifest's span: 10 ms frames, and a "
    "frame sounds when its level is within 30 dB of the span's loudest frame"
)


def log(msg):
    sys.stderr.write("eval: %s\n" % msg)
    sys.stderr.flush()


def utc_now():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


class Interrupted(Exception):
    pass


class Children:
    """Every process the harness starts, each in its own process group so its own children go
    with it, stopped on every way out (`stop_all` from main's finally)."""

    def __init__(self):
        self.procs = []

    def start(self, argv, **kw):
        p = subprocess.Popen(argv, start_new_session=True, **kw)
        self.procs.append(p)
        return p

    @staticmethod
    def stop(p, grace_s=5.0):
        if p.poll() is not None:
            return
        for sig, wait_s in ((signal.SIGTERM, grace_s), (signal.SIGKILL, 10.0)):
            try:
                os.killpg(p.pid, sig)
            except (ProcessLookupError, PermissionError):
                pass
            try:
                p.wait(timeout=wait_s)
                break
            except subprocess.TimeoutExpired:
                continue
        # A group member that outlived its leader is killed with the group.
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass

    def stop_all(self):
        for p in reversed(self.procs):
            self.stop(p)
        self.procs = []


def raw_lines(fd):
    """The lines read from file descriptor fd with os.read, each with its newline, then any rest.

    A buffered stream holds its lock for as long as a read waits; os.read holds none. A reader
    thread still blocked at exit would otherwise abort the interpreter's shutdown (SIGABRT, with a
    crash report and a dialog on macOS).
    """
    pending = b""
    while True:
        try:
            chunk = os.read(fd, 65536)
        except OSError:
            break
        if not chunk:
            break
        pending += chunk
        while True:
            end = pending.find(b"\n")
            if end < 0:
                break
            yield pending[: end + 1]
            pending = pending[end + 1:]
    if pending:
        yield pending


class StdioClient:
    """An MCP client over a server command's stdin and stdout, one JSON-RPC line each way. Its
    reader thread reads the server's stdout with os.read (raw_lines), so it holds no buffered
    stream's lock when the harness exits."""

    def __init__(self, argv, children, name, stderr_path):
        self.children = children
        self.err = open(stderr_path, "ab")
        self.p = children.start(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.err)
        self.lines = queue.Queue()
        self.next_id = 1
        self.name = name
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in raw_lines(self.p.stdout.fileno()):
            self.lines.put(line)
        self.lines.put(None)

    def _send(self, msg):
        self.p.stdin.write((json.dumps(msg) + "\n").encode())
        self.p.stdin.flush()

    def request(self, method, params, timeout_s):
        i = self.next_id
        self.next_id += 1
        self._send({"jsonrpc": "2.0", "id": i, "method": method, "params": params})
        until = time.monotonic() + timeout_s
        while True:
            left = until - time.monotonic()
            if left <= 0:
                raise TimeoutError("no answer to %s within %.0f s" % (method, timeout_s))
            try:
                line = self.lines.get(timeout=left)
            except queue.Empty:
                continue
            if line is None:
                raise ConnectionError("the server closed its output before answering %s" % method)
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            if msg.get("id") == i:
                return msg

    def initialize(self):
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": self.name, "version": "1"}}, 60)
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def call(self, tool, arguments, timeout_s=900):
        """(ok, text, value): value is the answer's text parsed as JSON when it is JSON."""
        msg = self.request("tools/call", {"name": tool, "arguments": arguments}, timeout_s)
        return call_outcome(msg)

    def close(self):
        try:
            self.p.stdin.close()
        except OSError:
            pass
        try:
            self.p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            pass
        Children.stop(self.p)
        self.err.close()


def call_outcome(msg):
    """(ok, text, value) of a tools/call answer."""
    if msg is None:
        return False, "no answer", None
    if "error" in msg:
        err = msg["error"]
        return False, err.get("message", json.dumps(err)) if isinstance(err, dict) else str(err), None
    result = msg.get("result") or {}
    text = "".join(c.get("text", "") for c in result.get("content", []) if isinstance(c, dict))
    try:
        value = json.loads(text)
    except ValueError:
        value = None
    return result.get("isError") is not True, text, value


# ---------------------------------------------------------------------------------------------
# References


def sha256_of(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def read_wav(path, want_samples=False):
    """The WAV's rate, channels and length; with want_samples, its samples averaged to mono, as
    floats. Reads PCM at 8, 16, 24 and 32 bits and 32-bit float, plain or extensible."""
    with open(path, "rb") as f:
        data = f.read()
    if data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        raise ValueError("%s is not a RIFF WAVE file" % path)
    pos, fmt, body = 12, None, None
    while pos + 8 <= len(data):
        cid, size = data[pos:pos + 4], struct.unpack("<I", data[pos + 4:pos + 8])[0]
        chunk = data[pos + 8:pos + 8 + size]
        if cid == b"fmt ":
            fmt = chunk
        elif cid == b"data":
            body = chunk
        pos += 8 + size + (size & 1)
    if fmt is None or body is None:
        raise ValueError("%s has no fmt or data chunk" % path)
    tag, channels, rate = struct.unpack("<HHI", fmt[:8])
    bits = struct.unpack("<H", fmt[14:16])[0]
    if tag == 0xFFFE and len(fmt) >= 26:
        tag = struct.unpack("<H", fmt[24:26])[0]
    width = bits // 8
    frames = len(body) // (width * channels) if width and channels else 0
    info = {"sample_rate": rate, "channels": channels, "bits": bits, "format": "float" if tag == 3 else "pcm",
            "seconds": round(frames / rate, 3) if rate else 0.0}
    if not want_samples:
        return info, None
    n = frames * channels
    if tag == 3 and bits == 32:
        raw = struct.unpack("<%df" % n, body[:n * 4])
    elif tag == 1 and bits == 16:
        raw = [v / 32768.0 for v in struct.unpack("<%dh" % n, body[:n * 2])]
    elif tag == 1 and bits == 32:
        raw = [v / 2147483648.0 for v in struct.unpack("<%di" % n, body[:n * 4])]
    elif tag == 1 and bits == 24:
        raw = [int.from_bytes(body[i:i + 3], "little", signed=True) / 8388608.0 for i in range(0, n * 3, 3)]
    elif tag == 1 and bits == 8:
        raw = [(v - 128) / 128.0 for v in body[:n]]
    else:
        raise ValueError("%s: format %d at %d bits is not read" % (path, tag, bits))
    if channels == 1:
        return info, list(raw)
    return info, [sum(raw[i:i + channels]) / channels for i in range(0, n, channels)]


def convert(src, dst):
    """MP3 (or any format the tool reads) to a mono 16-bit WAV at the source's own rate."""
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    part = dst + ".part.wav"
    if shutil.which("ffmpeg"):
        argv = ["ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-i", src, "-ac", "1", "-c:a", "pcm_s16le", part]
    elif shutil.which("afconvert"):
        argv = ["afconvert", "-f", "WAVE", "-d", "LEI16", "-c", "1", src, part]
    else:
        raise RuntimeError("neither ffmpeg nor afconvert is on PATH to convert %s" % src)
    r = subprocess.run(argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if r.returncode != 0:
        raise RuntimeError("%s failed on %s: %s" % (argv[0], src, r.stderr.decode(errors="replace").strip()))
    os.replace(part, dst)
    return argv[0]


def prepare_reference(row, refs):
    """The row's WAV, converted when missing, hashed and read: (facts, None) or (None, why)."""
    wav = os.path.join(refs, row["wav"])
    facts = {"wav": wav}
    if not os.path.isfile(wav):
        src = os.path.join(refs, row["source"])
        if not os.path.isfile(src):
            return None, "neither the WAV %s nor its source %s is there" % (wav, src)
        try:
            facts["converted_with"] = convert(src, wav)
        except (RuntimeError, OSError) as e:
            return None, str(e)
    digest = sha256_of(wav)
    facts["sha256"] = digest
    if digest != row.get("wav_sha256"):
        return None, "%s hashes %s but the manifest says %s: a different file from the one the spans were read on" % (
            wav, digest, row.get("wav_sha256"))
    try:
        info, _ = read_wav(wav)
    except (ValueError, struct.error) as e:
        return None, str(e)
    facts.update(info)
    return facts, None


def write_wav(path, rate, samples):
    """A mono 16-bit PCM WAV."""
    body = b"".join(struct.pack("<h", max(-32768, min(32767, int(round(v * 32767))))) for v in samples)
    with open(path, "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", 36 + len(body)) + b"WAVE")
        f.write(b"fmt " + struct.pack("<IHHIIHH", 16, 1, 1, rate, rate * 2, 2, 16))
        f.write(b"data" + struct.pack("<I", len(body)) + body)


def fake_reference(folder, rate):
    """The dry run's one reference: 2 s of seeded noise at rate, written to folder, and a
    one-row manifest for it (a steady texture in the reach set)."""
    import random

    os.makedirs(folder, exist_ok=True)
    rnd = random.Random(3300)
    name = "dry-run-noise-%d.wav" % rate
    path = os.path.join(folder, name)
    write_wav(path, rate, [rnd.uniform(-0.25, 0.25) for _ in range(2 * rate)])
    row = {"id": "dry01", "set": "reach", "category": "texture", "comparator": "measure", "texture_mode": "steady",
           "name": "dry-run noise", "source": name, "wav": name, "wav_sha256": sha256_of(path), "midi": None,
           "ref_start_s": 0.2, "ref_end_s": 1.8, "pitch_band_hz": None,
           "what": "seeded white noise at %d Hz, made by the dry run" % rate}
    fake = {"format": "ps3300-eval-references", "version": 1,
            "sets": {"control": {"rows": "to record (none yet)"}, "reach": {"counts": True}},
            "references": [row]}
    with open(os.path.join(folder, "manifest.json"), "w", encoding="utf-8") as f:
        json.dump(fake, f, indent=1)
    return fake


def first_phrase(samples, rate, start_s, end_s):
    """PHRASE_RULE over samples[start_s:end_s]: (from_s, to_s) in the file, or None when silent."""
    a, b = int(start_s * rate), min(int(end_s * rate), len(samples))
    hop = max(1, int(0.01 * rate))
    levels = []
    for i in range(a, b - hop + 1, hop):
        ms = sum(v * v for v in samples[i:i + hop]) / hop
        levels.append(10.0 * math.log10(ms) if ms > 0 else -200.0)
    if not levels or max(levels) <= -200.0:
        return None
    gate = max(levels) - 30.0
    onset = next(i for i, v in enumerate(levels) if v >= gate)
    end = len(levels)
    quiet = 0
    for i in range(onset, len(levels)):
        quiet = quiet + 1 if levels[i] < gate else 0
        if quiet >= 15:
            end = i - quiet + 1
            break
    end = min(end, onset + 500)
    from_s = start_s + onset * 0.01
    to_s = min(end_s, start_s + end * 0.01)
    return round(from_s, 3), round(to_s, 3)


# ---------------------------------------------------------------------------------------------
# What the agent did, from its tap log


def read_calls(path):
    """The run's tools/call requests in order, each with its answer, and the tools/list it saw:
    ([{"tool", "arguments", "ok", "text", "value", "t"}], {tool: annotations})."""
    requests, answers, tools = {}, {}, {}
    order = []
    if not os.path.isfile(path):
        return [], {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            try:
                e = json.loads(line)
            except ValueError:
                continue
            msg = e.get("msg")
            if not isinstance(msg, dict):
                continue
            if e.get("dir") == "in" and "method" in msg and "id" in msg:
                requests[msg["id"]] = (msg, e.get("t"))
                order.append(msg["id"])
            elif e.get("dir") == "out" and "id" in msg and ("result" in msg or "error" in msg):
                answers[msg["id"]] = msg
    calls = []
    for i in order:
        msg, t = requests[i]
        if msg.get("method") == "tools/list" and i in answers:
            for tool in (answers[i].get("result") or {}).get("tools", []):
                tools[tool.get("name")] = tool.get("annotations") or {}
        if msg.get("method") != "tools/call":
            continue
        params = msg.get("params") or {}
        ok, text, value = call_outcome(answers.get(i))
        calls.append({"tool": params.get("name"), "arguments": params.get("arguments") or {}, "ok": ok,
                      "text": text, "value": value, "t": t})
    attach_jobs(calls)
    return calls, tools


def attach_jobs(calls):
    """Give each successful start_job the end of its job as the agent's own get_job read it, the
    last such read after it: call["job"] = {"id", "state", "ok", "value"}, value being the tool's
    result. A job the agent never read as ended gets none."""
    for i, c in enumerate(calls):
        if c["tool"] != "start_job" or not c["ok"] or not isinstance(c["value"], dict):
            continue
        job_id = c["value"].get("job_id")
        if not job_id:
            continue
        for later in calls[i + 1:]:
            v = later["value"]
            if (later["tool"] == "get_job" and later["ok"] and later["arguments"].get("job_id") == job_id
                    and isinstance(v, dict) and v.get("state") in JOB_ENDED):
                result = v.get("result") or {}
                c["job"] = {"id": job_id, "state": v["state"], "ok": v["state"] == "done" and result.get("is_error") is False,
                            "value": result.get("content")}


def direct(call):
    """The call as a direct call: a start_job's tool and arguments, with the job's result as its
    answer; any other call as it is."""
    if call["tool"] != "start_job":
        return call
    args = call["arguments"]
    job = call.get("job") or {}
    return {"tool": args.get("tool"), "arguments": args.get("arguments") or {}, "ok": call["ok"] and job.get("ok") is True,
            "value": job.get("value"), "job": job.get("id")}


def takes_of(call):
    """The takes one successful call made, by DEFINITIONS["take"]."""
    if not call["ok"]:
        return 0
    if call["tool"] == "start_job":
        if call["arguments"].get("tool") not in RECORDING_TOOLS:
            return 0
        inner = direct(call)
        return takes_of(inner) if inner["ok"] else 1
    tool, args, value = call["tool"], call["arguments"], call["value"]
    if tool not in RECORDING_TOOLS:
        return 0
    if tool == "measure" and args.get("texture") is not None and not args.get("notes"):
        return 0  # a texture call with no notes reads the reference only
    reported = (((value or {}).get("summary") or {}).get("repeats") or {}).get("takes") if isinstance(value, dict) else None
    return reported if isinstance(reported, int) and reported > 0 else 1


def attempts_of(calls):
    """(attempts, attempts whose first call succeeded), by DEFINITIONS["attempt"]."""
    attempts = first_ok = 0
    prev = None
    for c in calls:
        if prev is not None and not prev["ok"] and prev["tool"] == c["tool"]:
            prev = c
            continue
        attempts += 1
        first_ok += 1 if c["ok"] else 0
        prev = c
    return attempts, first_ok


def is_comparison(call):
    """A comparison by DEFINITIONS["comparison"]: a successful comparator call that made a take
    against a reference, directly or as a job. Read it through `direct`."""
    call = direct(call)
    if not call["ok"] or not isinstance(call["arguments"], dict):
        return False
    args = call["arguments"]
    if call["tool"] == "compare_gesture":
        return bool(args.get("reference_wav"))
    if call["tool"] == "measure" and args.get("reference_wav"):
        return args.get("texture") is None or bool(args.get("notes"))
    return False


def names_reference(call, sha256, cache):
    path = direct(call)["arguments"].get("reference_wav")
    if not isinstance(path, str) or not os.path.isfile(path):
        return False
    if path not in cache:
        cache[path] = sha256_of(path)
    return cache[path] == sha256


def changes_sound(call, tools):
    if not call["ok"]:
        return False
    tool = call["tool"]
    if tool in NEUTRAL_TOOLS or (tools.get(tool) or {}).get("readOnlyHint") is True:
        return False
    if tool == "start_job" and call["arguments"].get("tool") in ("measure", "compare_gesture"):
        return False
    return True


def verification(calls, tools, sha256):
    """(verified, the last comparison against the reference as a direct call, or None), by
    DEFINITIONS["verified"]. A comparison through a job sits where its start_job does."""
    cache = {}
    last = None
    for i, c in enumerate(calls):
        if c["ok"] and is_comparison(c) and names_reference(c, sha256, cache):
            last = i
    if last is None:
        return False, None
    later_change = any(changes_sound(c, tools) for c in calls[last + 1:])
    return not later_change, direct(calls[last])


def run_metrics(calls, tools, sha256):
    """(the run's counts, its last comparison against the reference as a direct call or None)."""
    takes = sum(takes_of(c) for c in calls)
    attempts, first_ok = attempts_of(calls)
    verified, comparison = verification(calls, tools, sha256)
    metrics = {"calls": len(calls), "takes": takes, "attempts": attempts, "first_try_ok": first_ok, "verified": verified}
    if comparison is not None and comparison.get("job"):
        metrics["compared_through_job"] = comparison["job"]
    return metrics, comparison


def ratio(a, b, digits=3):
    return round(a / b, digits) if b else None


def summarize(all_runs):
    """The three metrics over a list of run rows, leaving out the unreached (counted apart)."""
    runs = [r for r in all_runs if not r.get("unreached")]
    unreached = len(all_runs) - len(runs)
    return dict(figures(runs), unreached=unreached)


def figures(runs):
    takes = sum(r["metrics"]["takes"] for r in runs)
    accepted = sum(1 for r in runs if r.get("accepted") is True)
    verified = sum(1 for r in runs if r["metrics"]["verified"])
    attempts = sum(r["metrics"]["attempts"] for r in runs)
    first_ok = sum(r["metrics"]["first_try_ok"] for r in runs)
    return {"runs": len(runs), "takes": takes, "accepted": accepted, "takes_per_accepted_sound": ratio(takes, accepted, 2),
            "verified": verified, "share_verified": ratio(verified, len(runs)), "attempts": attempts,
            "first_try_ok": first_ok, "first_try_call_success": ratio(first_ok, attempts)}


# ---------------------------------------------------------------------------------------------
# Anchors


def distances(tool, value):
    """The distances ACCEPT_RULE reads from one comparator answer, per take: {name: [values]}."""
    if not isinstance(value, dict):
        return {}
    if tool == "compare_gesture":
        c = value.get("comparison") or {}
        return {k: [c[k]] for k in ("pitch_rms_semitones", "level_rms_db") if isinstance(c.get(k), (int, float))}
    if "texture" in value:
        s = value.get("summary") or {}
        return {k: [s[k]] for k in ("band_level_rms_db", "flatness_rms") if isinstance(s.get(k), (int, float))}
    per_take = (((value.get("summary") or {}).get("repeats") or {}).get("harmonic_err_db_per_take")) or []
    vals = [v for v in per_take if isinstance(v, (int, float))]
    return {"harmonic_err_db": vals} if vals else {}


def judge(tool, retakes, null):
    """(accepted, detail) by ACCEPT_RULE from the retakes' distances and the null's."""
    detail = {}
    if not retakes:
        return False, {"why": "no retake read"}
    if not null:
        return False, {"why": "the null gave no distance"}
    names = set(retakes)
    if tool == "compare_gesture" and "pitch_rms_semitones" not in null:
        names.discard("pitch_rms_semitones")
    if not names:
        return False, {"why": "no distance on both sides"}
    accepted = True
    for name in sorted(names):
        vals = retakes.get(name) or []
        if len(vals) < RETAKES or name not in null:
            detail[name] = {"retakes": vals, "null": null.get(name), "why": "missing on one side"}
            accepted = False
            continue
        mean = sum(vals) / len(vals)
        spread = max(vals) - min(vals)
        margin = null[name][0] - mean
        ok = margin > spread
        detail[name] = {"retakes": vals, "mean": round(mean, 3), "spread": round(spread, 3), "null": null[name][0],
                        "null_minus_mean": round(margin, 3), "passes": ok}
        accepted = accepted and ok
    return accepted, detail


def anchor_call(call, repeats):
    """The agent's comparator call with repeats set, for the anchors."""
    args = json.loads(json.dumps(call["arguments"]))
    if call["tool"] == "measure" and args.get("texture") is None:
        args["repeats"] = repeats
    args.pop("save_wav", None)
    return args


def read_anchors(client, call, init_patch):
    """(accepted, record) for one run, by ACCEPT_RULE."""
    tool = call["tool"]
    record = {"call": {"tool": tool, "arguments": call["arguments"]}}
    retakes = {}
    offset = None
    # Control lapses when the agent's session disconnects; taking it here names a holder that
    # kept it instead of failing at the first take.
    ok, text, _ = client.call("acquire_control", {})
    if not ok:
        record["why"] = "control of the synth was refused: %s" % text[:400]
        return False, record
    if tool == "measure" and call["arguments"].get("texture") is None:
        ok, text, value = client.call(tool, anchor_call(call, RETAKES))
        if not ok:
            record["why"] = "the retakes failed: %s" % text[:400]
            return False, record
        retakes = distances(tool, value)
        offset = value.get("expect_offset_semitones") if isinstance(value, dict) else None
    else:
        for k in range(RETAKES):
            ok, text, value = client.call(tool, anchor_call(call, 1))
            if not ok:
                record["why"] = "retake %d failed: %s" % (k + 1, text[:400])
                return False, record
            for name, vals in distances(tool, value).items():
                retakes.setdefault(name, []).extend(vals)
    record["retakes"] = retakes
    ok, text, _ = client.call("apply_semantic_patch", {"patch_name": "Init Program", "rationale": "The eval's null anchor.",
                                                     "patch": init_patch, "clear_cables": True})
    if not ok:
        record["why"] = "the Init Program did not load: %s" % text[:400]
        return False, record
    null_args = anchor_call(call, 1)
    ok, text, value = client.call(tool, null_args)
    if ok and offset is not None and isinstance(value, dict):
        init_offset = value.get("expect_offset_semitones")
        if isinstance(init_offset, (int, float)) and init_offset != offset:
            # The same sounding pitch on the Init Program: the key moves by the footage difference.
            for n in null_args.get("notes", []):
                n["midi"] = int(round(n["midi"] + offset - init_offset))
            record["null_keys_moved_semitones"] = offset - init_offset
            ok, text, value = client.call(tool, null_args)
    record["null_call"] = null_args
    if not ok:
        record["why"] = "the null failed: %s" % text[:400]
        record["null_refusal"] = text[:400]
        return False, record
    null = distances(tool, value)
    record["null"] = null
    accepted, detail = judge(tool, retakes, null)
    record["judged"] = detail
    return accepted, record


# ---------------------------------------------------------------------------------------------
# Running


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    if port == WORKSTATION_PORT:
        return free_port()
    return port


def health(port):
    """The workstation's /health on port, or why it does not answer as one."""
    try:
        with urllib.request.urlopen("http://127.0.0.1:%d/health" % port, timeout=5) as r:
            body = json.loads(r.read().decode())
    except (OSError, ValueError) as e:
        return None, "no PS-3300 workstation answers /health on 127.0.0.1:%d (%s)" % (port, e)
    return body, None


def expand(argv, values):
    out = []
    for a in argv:
        for k, v in values.items():
            a = a.replace("{%s}" % k, v)
        out.append(a)
    return out


def agent_argv(spec):
    if spec.strip().startswith("["):
        argv = json.loads(spec)
        if not (isinstance(argv, list) and argv and all(isinstance(a, str) for a in argv)):
            raise ValueError("PS3300_EVAL_AGENT as JSON must be a non-empty array of strings")
        return argv
    return shlex.split(spec)


def resolved_argv(argv):
    """argv with each relative path given as its own argument, one that names a file or folder
    from the harness's folder, made absolute: the agent runs in its run folder, where the same
    relative path names nothing. A placeholder ("{task_file}") is left for `expand`."""
    return [os.path.abspath(a) if a and "{" not in a and not os.path.isabs(a) and os.path.exists(a) else a for a in argv]


def fold_key(midi):
    """The nearest key to a MIDI pitch, folded by octaves into the keyboard's 48 to 96."""
    k = int(round(midi))
    while k < 48:
        k += 12
    while k > 96:
        k -= 12
    return k


def verified_record(row, ref, run_dir, work, record):
    """The verified_against record a preset saved from an accepted held run would carry
    (PresetFile.verified_against): the reference WAV's sha256, the run that made the take, and the
    retakes' mean harmonic_err_db under the metric measure reads it with now. None for a run whose
    comparator gives no harmonic error."""
    vals = ((record.get("retakes") or {}).get("harmonic_err_db")) or []
    if row["category"] != "held" or not vals:
        return None
    return {"wav_sha256": ref["sha256"], "take_id": os.path.relpath(run_dir, os.path.dirname(work)),
            "harmonic_err_db": round(sum(vals) / len(vals), 2), "metric": "h2-h8+bands"}


def task_text(row, ref, span, preset_name):
    wav = ref["wav"]
    lines = [
        "Recreate a sound from a recording on the Korg PS-3300, through the ps3300 MCP server's tools.",
        "",
        "Reference: %s (sha256 %s), %s." % (wav, ref["sha256"], row.get("what", "")),
        "Span: %.3f to %.3f s of that file. Category: %s." % (span[0], span[1], row["category"]),
    ]
    if row["category"] == "held":
        lines.append("Compare with measure: reference_wav %s, notes [{\"midi\": the key that sounds MIDI %.0f on your "
                     "patch, \"ref_start_s\": %.3f, \"ref_end_s\": %.3f}]. The reference note sounds at MIDI %.2f."
                     % (wav, round(row["midi"]), span[0], span[1], row["midi"]))
    elif row["category"] == "gesture":
        band = row.get("pitch_band_hz")
        lines.append("Compare with compare_gesture: reference_wav %s, ref_start_s %.3f, ref_end_s %.3f%s, and the note "
                     "or trajectory that plays your gesture." % (wav, span[0], span[1],
                                                                 ", pitch_band_hz %s" % json.dumps(band) if band else ""))
    else:
        lines.append("Compare with measure's texture mode: reference_wav %s, notes (the keys to hold together) and "
                     "texture {\"mode\": \"%s\", \"ref_start_s\": %.3f, \"ref_end_s\": %.3f}."
                     % (wav, row.get("texture_mode", "steady"), span[0], span[1]))
    lines += ["When the sound is as close as you can get it, compare it once more against the recording, then save it "
              "with save_preset as \"%s\" and stop." % preset_name, ""]
    return "\n".join(lines)


class Session:
    def __init__(self, a, manifest, children):
        self.a = a
        self.manifest = manifest
        self.children = children
        self.out = open(a.out, "a", encoding="utf-8")
        self.work = os.path.splitext(a.out)[0] + ".runs"
        os.makedirs(self.work, exist_ok=True)
        with open(INIT_PATCH, encoding="utf-8") as f:
            self.init_patch = json.load(f)
        self.port = free_port() if a.dry_run else a.port
        self.presets = None
        if a.dry_run and not a.server_cmd:
            self.presets = os.path.join(self.work, "presets")
            os.makedirs(self.presets, exist_ok=True)
        self.profile = a.tools
        self.agent_spec = a.agent or os.environ.get("PS3300_EVAL_AGENT")
        if not self.agent_spec and a.dry_run:
            self.agent_spec = json.dumps([sys.executable, "-I", STAND_IN_AGENT, "--calls", a.calls or DRY_RUN_CALLS,
                                          "--run-dir", "{run_dir}"])
        if not self.agent_spec:
            raise SystemExit("PS3300_EVAL_AGENT is not set: give the agent's command (or --agent), or run with --dry-run")
        self.agent = resolved_argv(agent_argv(self.agent_spec))
        self.listed = None
        self.unreached = 0

    def server_argv(self, profile=None):
        """The MCP server command: the agent's under its profile, or with profile "all" the
        harness's own, which reads the pre-reads and the anchors whatever the agent may call."""
        if self.a.server_cmd:
            return json.loads(self.a.server_cmd)
        argv = [self.a.bin, "--mcp-stdio", "--no-midi", "--no-audio-hub", "--port", str(self.port), "--tools", profile or self.profile]
        if self.presets:
            argv += ["--presets-dir", self.presets]
        return argv

    def write(self, row):
        self.out.write(json.dumps(dict(row, tool_profile=self.profile)) + "\n")
        self.out.flush()

    def client(self, run_dir, profile="all"):
        c = StdioClient(self.server_argv(profile), self.children, "ps3300-eval-harness", os.path.join(run_dir, "harness-server.log"))
        c.initialize()
        return c

    def list_tools(self):
        """The tools the agent's profile lists, read once from its own server command; a server
        that does not answer stops the harness before any row."""
        try:
            c = self.client(self.work, self.profile)
            try:
                msg = c.request("tools/list", {}, 60)
            finally:
                c.close()
        except (TimeoutError, ConnectionError, OSError) as e:
            raise Interrupted("the agent's MCP server command did not list its tools: %s (its stderr is in %s)" % (
                e, os.path.join(self.work, "harness-server.log")))
        self.listed = sorted(t.get("name") for t in (msg.get("result") or {}).get("tools", []))
        return self.listed

    def check_workstation(self):
        if self.a.dry_run:
            return None
        body, why = health(self.port)
        if why:
            return why
        if not isinstance(body, dict) or body.get("service") != "ps3300-workstation":
            return "what answers /health on port %d is not a PS-3300 workstation: %s" % (self.port, json.dumps(body)[:300])
        worker = body.get("worker")
        if not (isinstance(worker, dict) and worker.get("alive") is True):
            return "the workstation on port %d says its MIDI worker is not alive: %s" % (self.port, json.dumps(worker)[:300])
        return None

    def run_agent(self, row, ref, span, run_dir, run_k):
        calls_log = os.path.join(run_dir, "calls.jsonl")
        # The server starts in the harness's folder, as the harness's own reads start it, so a
        # relative path in --server-cmd names the same file for both.
        mcp_command = [sys.executable, "-I", TAP, "--log", calls_log, "--cwd", os.getcwd(), "--"] + self.server_argv()
        mcp_config = os.path.join(run_dir, "mcp.json")
        with open(mcp_config, "w", encoding="utf-8") as f:
            json.dump({"mcpServers": {"ps3300": {"command": mcp_command[0], "args": mcp_command[1:]}}}, f, indent=1)
        preset_name = "eval %s run %d" % (row["id"], run_k)
        task_file = os.path.join(run_dir, "task.md")
        with open(task_file, "w", encoding="utf-8") as f:
            f.write(task_text(row, ref, span, preset_name))
        values = {"task_file": task_file, "mcp_config": mcp_config, "mcp_command": json.dumps(mcp_command),
                  "reference_wav": ref["wav"], "row_id": row["id"], "run_dir": run_dir}
        argv = expand(self.agent, values)
        env = dict(os.environ)
        row_for_agent = dict(row, ref_start_s=span[0], ref_end_s=span[1])
        env.update({"PS3300_EVAL_TASK_FILE": task_file, "PS3300_EVAL_MCP_CONFIG": mcp_config,
                    "PS3300_EVAL_MCP_COMMAND": json.dumps(mcp_command), "PS3300_EVAL_REFERENCE_WAV": ref["wav"],
                    "PS3300_EVAL_ROW": json.dumps(row_for_agent), "PS3300_EVAL_RUN_DIR": run_dir})
        started = time.monotonic()
        with open(os.path.join(run_dir, "agent.log"), "ab") as agent_log:
            p = self.children.start(argv, stdin=subprocess.DEVNULL, stdout=agent_log, stderr=agent_log, env=env, cwd=run_dir)
            timed_out = False
            try:
                p.wait(timeout=self.a.timeout_s)
            except subprocess.TimeoutExpired:
                timed_out = True
                log("%s run %d: the agent ran past %d s; stopping its process group" % (row["id"], run_k, self.a.timeout_s))
            Children.stop(p)
        return {"exit": p.returncode, "timed_out": timed_out, "seconds": round(time.monotonic() - started, 1),
                "preset_name": preset_name}, calls_log

    @staticmethod
    def preread_call(row, ref, span):
        """The comparator call that reads the row's reference span, by PREREAD_RULE."""
        if row["category"] == "texture":
            return "measure", {"reference_wav": ref["wav"], "notes": [],
                               "texture": {"mode": row.get("texture_mode", "steady"), "ref_start_s": span[0], "ref_end_s": span[1]}}
        if row["category"] == "held":
            key = fold_key(row["midi"])
            return "measure", {"reference_wav": ref["wav"], "repeats": 1, "expect_offset_semitones": round(row["midi"] - key, 3),
                               "notes": [{"midi": key, "ref_start_s": span[0], "ref_end_s": span[1]}]}
        key = fold_key(row["midi"]) if isinstance(row.get("midi"), (int, float)) else 60
        args = {"reference_wav": ref["wav"], "ref_start_s": span[0], "ref_end_s": span[1], "note": {"midi": key}}
        if row.get("pitch_band_hz"):
            args["pitch_band_hz"] = row["pitch_band_hz"]
        return "compare_gesture", args

    def preread(self, row, ref, span, row_dir):
        """(refusal, record) by PREREAD_RULE: refusal is the tool's words when it refused the
        reference span itself (or read a held reference note as other than ok), else None; record
        says what was called and what came back, or why the read did not happen."""
        tool, args = self.preread_call(row, ref, span)
        record = {"rule": "PREREAD_RULE", "call": {"tool": tool, "arguments": args}}
        try:
            c = self.client(row_dir)
            try:
                ok, text = True, ""
                if row["category"] != "texture":
                    ok, text, _ = c.call("acquire_control", {}, 60)
                    if ok:
                        ok, text, _ = c.call("apply_semantic_patch", {"patch_name": "Init Program", "rationale": "The eval's pre-read.",
                                                                      "patch": self.init_patch, "clear_cables": True}, 120)
                    if not ok:
                        record.update(read=False, why="the Init Program did not load: %s" % text[:400])
                        return None, record
                ok, text, value = c.call(tool, args, 300)
            finally:
                c.close()
        except (TimeoutError, ConnectionError, OSError) as e:
            record.update(read=False, why="the read did not finish: %s" % e)
            return None, record
        if not ok:
            if reference_refusal(text):
                record["read"] = True
                return text[:600], record
            record.update(read=False, why=text[:400])
            return None, record
        record["read"] = True
        if row["category"] == "held":
            notes = value.get("notes") if isinstance(value, dict) else None
            reading = (notes[0].get("reference") or {}) if isinstance(notes, list) and notes and isinstance(notes[0], dict) else {}
            verdict = reading.get("verdict")
            record["reference_verdict"] = verdict
            if verdict is None:
                record["why"] = "the result held no reading of the reference note"
            elif verdict != "ok":
                detail = reading.get("verdict_detail")
                return "the reference note reads %s%s" % (verdict, ": %s" % detail if detail else ""), record
        return None, record

    def run_row(self, row):
        base = {"kind": "row", "id": row["id"], "set": row["set"], "category": row["category"], "dry_run": self.a.dry_run}
        if row["category"] == "chord" or row.get("comparator") == "unscored":
            self.write(dict(base, scored=False, why="unscored: no chord comparison exists"))
            return []
        comparator = COMPARATOR.get(row["category"])
        if comparator not in (self.listed or []):
            self.write(dict(base, scored=False, why="not run: its comparator %s is not among the tools the %s profile lists, "
                                                    "so the agent could not compare; run it with --tools all" % (comparator, self.profile)))
            return []
        ref, why = prepare_reference(row, self.a.refs)
        if why:
            self.write(dict(base, dropped=why))
            return []
        span = [row["ref_start_s"], row["ref_end_s"]]
        cut = None
        if row["category"] == "gesture":
            _, samples = read_wav(ref["wav"], want_samples=True)
            phrase = first_phrase(samples, ref["sample_rate"], span[0], span[1])
            if phrase is None:
                self.write(dict(base, dropped="the span is silent", reference=ref))
                return []
            cut = {"manifest_span_s": span, "span_s": list(phrase), "rule": PHRASE_RULE}
            span = list(phrase)
        row_dir = os.path.join(self.work, row["id"])
        os.makedirs(row_dir, exist_ok=True)
        if row["category"] != "texture":
            why = self.check_workstation()
            if why:
                raise Interrupted(why)
        refusal, preread = self.preread(row, ref, span, row_dir)
        if refusal:
            self.write(dict(base, dropped="the tool refused the reference span: %s" % refusal, preread=preread, reference=ref, cut=cut))
            return []
        if not preread.get("read"):
            log("%s: the reference was not pre-read (%s); the row runs" % (row["id"], preread.get("why")))
        runs = []
        for k in range(1, self.a.runs + 1):
            why = self.check_workstation()
            if why:
                raise Interrupted(why)
            run_dir = os.path.join(row_dir, "run%d" % k)
            os.makedirs(run_dir, exist_ok=True)
            log("%s run %d of %d" % (row["id"], k, self.a.runs))
            agent, calls_log = self.run_agent(row, ref, span, run_dir, k)
            calls, tools = read_calls(calls_log)
            metrics, comparison = run_metrics(calls, tools, ref["sha256"])
            run = dict(base, kind="run", run=k, span_s=span, cut=cut, preread=preread, agent=agent,
                       tools_listed=len(tools), metrics=metrics, reference={"wav": ref["wav"], "sha256": ref["sha256"],
                                                                            "sample_rate": ref["sample_rate"]})
            if not tools and not calls:
                self.unreached += 1
                tail = ""
                try:
                    with open(os.path.join(run_dir, "agent.log"), encoding="utf-8", errors="replace") as f:
                        tail = " | ".join(f.read().strip().splitlines()[-3:])[-400:]
                except OSError:
                    pass
                run["unreached"] = ("the agent never reached the MCP server: no tools/list and no tools/call passed the tap "
                                    "(agent exit %s%s); the run is left out of the figures" % (agent["exit"], ", agent.log ends: " + tail if tail else ""))
                log("%s run %d: %s" % (row["id"], k, run["unreached"]))
            if comparison is None:
                run["accepted"] = False
                run["anchors"] = {"why": "the agent made no comparison against this reference, so there is nothing to retake"}
            else:
                try:
                    c = self.client(run_dir)
                    try:
                        accepted, record = read_anchors(c, comparison, self.init_patch)
                    finally:
                        c.close()
                except (TimeoutError, ConnectionError, OSError) as e:
                    accepted, record = False, {"why": "the anchor read did not finish: %s" % e}
                run["accepted"] = accepted
                run["anchors"] = record
                if accepted:
                    stored = verified_record(row, ref, run_dir, self.work, record)
                    if stored:
                        # What a preset saved from this run would carry; the harness writes no preset file.
                        run["verified_against"] = stored
            self.write(run)
            runs.append(run)
        return runs


def load_manifest(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def chosen_rows(manifest, sets, ids):
    rows = manifest["references"]
    if ids:
        wanted = set(ids)
        rows = [r for r in rows if r["id"] in wanted]
        missing = wanted - {r["id"] for r in rows}
        if missing:
            raise SystemExit("no manifest row named %s" % ", ".join(sorted(missing)))
    if sets:
        rows = [r for r in rows if r["set"] in sets]
    return rows


def cmd_prepare(a):
    manifest = load_manifest(a.manifest)
    bad = 0
    for row in manifest["references"]:
        ref, why = prepare_reference(row, a.refs)
        if why:
            bad += 1
            log("%s: %s" % (row["id"], why))
    sys.stdout.write(json.dumps({"rows": len(manifest["references"]), "refused": bad}) + "\n")
    return 1 if bad else 0


def cmd_run(a):
    if a.manifest is None and a.dry_run:
        folder = os.path.join(os.path.splitext(a.out)[0] + ".runs", "fake-reference")
        manifest = fake_reference(folder, a.fake_rate or 48000)
        a.refs, a.manifest = folder, os.path.join(folder, "manifest.json")
    else:
        a.manifest = a.manifest or MANIFEST
        manifest = load_manifest(a.manifest)
    set_info = manifest.get("sets", {})
    sets = a.sets.split(",") if a.sets else [s for s, v in set_info.items() if v.get("counts", True)]
    rows = chosen_rows(manifest, sets, a.rows.split(",") if a.rows else None)
    children = Children()

    def on_signal(signum, _frame):
        raise Interrupted("signal %d" % signum)

    for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(s, on_signal)
    session = None
    status = 0
    all_runs = []
    try:
        session = Session(a, manifest, children)
        why = session.check_workstation()
        if not why:
            try:
                session.list_tools()
            except Interrupted as e:
                why = str(e)
        session.write({"kind": "header", "started": utc_now(), "dry_run": a.dry_run, "server": session.server_argv(),
                       "harness_server": session.server_argv("all"), "agent": session.agent, "tools_listed": session.listed,
                       "refs": a.refs, "manifest": a.manifest, "manifest_sha256": sha256_of(a.manifest), "runs_per_row": a.runs,
                       "sets": sets, "definitions": DEFINITIONS, "accept_rule": ACCEPT_RULE, "phrase_rule": PHRASE_RULE,
                       "preread_rule": PREREAD_RULE})
        if why:
            raise Interrupted(why)
        for s in sets:
            in_set = [r for r in rows if r["set"] == s]
            if not in_set:
                info = set_info.get(s, {})
                session.write({"kind": "set_empty", "set": s, "dry_run": a.dry_run,
                               "why": info.get("rows", "no row of this set was chosen")})
                continue
            for row in in_set:
                all_runs += session.run_row(row)
    except Interrupted as e:
        status = 2
        log("stopped: %s" % e)
        if session:
            session.write({"kind": "stopped", "why": str(e), "at": utc_now(), "dry_run": a.dry_run})
    except Exception as e:  # noqa: BLE001 (the row says what stopped the run before the error goes up)
        if session:
            session.write({"kind": "stopped", "why": "%s: %s" % (type(e).__name__, e), "at": utc_now(), "dry_run": a.dry_run})
        raise
    finally:
        children.stop_all()
    if session:
        summaries = []
        for s in sets:
            runs = [r for r in all_runs if r["set"] == s]
            counts = set_info.get(s, {}).get("counts", True)
            row = dict(kind="summary", set=s, category="all", counts=counts, dry_run=a.dry_run, tool_profile=session.profile,
                       **summarize(runs))
            if not counts:
                row["counts_after"] = set_info.get(s, {}).get("counts_after")
            summaries.append(row)
            for cat in sorted({r["category"] for r in runs}):
                summaries.append(dict(kind="summary", set=s, category=cat, counts=counts, dry_run=a.dry_run,
                                      tool_profile=session.profile, **summarize([r for r in runs if r["category"] == cat])))
        for row in summaries:
            session.write(row)
        session.out.close()
        sys.stdout.write(json.dumps({"out": a.out, "summaries": summaries}) + "\n")
        if session.unreached and status == 0:
            log("%d run(s) never reached the MCP server; see the rows marked unreached" % session.unreached)
            status = UNREACHED_STATUS
    return status


def main(argv=None):
    ap = argparse.ArgumentParser(description="The PS-3300 eval harness.")
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("run", "prepare"):
        p = sub.add_parser(name)
        p.add_argument("--refs", default=os.environ.get("PS3300_EVAL_REFS") or DEFAULT_REFS)
        p.add_argument("--manifest", help="default references.json here; with --dry-run, one fake reference it makes")
        if name == "run":
            p.add_argument("--dry-run", action="store_true", help="plumbing only: no synth, nothing on port 3300")
            p.add_argument("--fake-rate", type=int, help="the dry run's fake reference's sample rate; default 48000")
            p.add_argument("--sets", help="comma-separated sets; default every set whose counts is true")
            p.add_argument("--rows", help="comma-separated row ids")
            p.add_argument("--runs", type=int, help="runs per row; default 3, or 1 with --dry-run")
            p.add_argument("--out", help="JSONL file; default eval-runs/<UTC time>.jsonl in the references folder, "
                                         "or target/eval/<UTC time>-dry-run.jsonl in the repository with --dry-run")
            p.add_argument("--port", type=int, help="the workstation's MCP port; default 3300 (not with --dry-run)")
            p.add_argument("--tools", default="all", choices=["all", "core"], help="the tool profile the agent sees")
            p.add_argument("--timeout-s", type=int, default=1800, help="each run's time limit for the agent")
            p.add_argument("--agent", help="the agent's command; default PS3300_EVAL_AGENT")
            p.add_argument("--calls", help="the stand-in agent's call list with --dry-run; default dry_run_calls.json")
            p.add_argument("--server-cmd", help="a JSON array: the MCP server command instead of the ps3300 bridge (--dry-run only)")
            p.add_argument("--bin", default=os.path.join(REPO, "target", "release", "ps3300"), help="the ps3300 binary")
    a = ap.parse_args(argv)
    # Every path is read from the folder the harness runs in, here, once: the agent runs in its
    # own run folder, where a relative path would name nothing.
    a.refs = os.path.abspath(a.refs)
    if a.manifest:
        a.manifest = os.path.abspath(a.manifest)
    if a.cmd == "prepare":
        a.manifest = a.manifest or MANIFEST
        return cmd_prepare(a)
    a.bin = os.path.abspath(a.bin)
    if a.calls:
        a.calls = os.path.abspath(a.calls)
    if a.dry_run:
        if a.port is not None:
            ap.error("--dry-run talks to no workstation, so it takes no --port")
    else:
        for flag, value in (("--server-cmd", a.server_cmd), ("--fake-rate", a.fake_rate), ("--calls", a.calls)):
            if value is not None:
                ap.error("%s is for --dry-run only: a real run talks to the workstation" % flag)
        a.port = a.port or WORKSTATION_PORT
    if a.runs is None:
        a.runs = 1 if a.dry_run else 3
    if not a.out:
        stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
        a.out = (os.path.join(REPO, "target", "eval", stamp + "-dry-run.jsonl") if a.dry_run
                 else os.path.join(a.refs, "eval-runs", stamp + ".jsonl"))
    a.out = os.path.abspath(a.out)
    os.makedirs(os.path.dirname(a.out), exist_ok=True)
    if not a.server_cmd and not os.path.isfile(a.bin):
        ap.error("no ps3300 binary at %s: build it (cargo build --release) or give --bin" % a.bin)
    return cmd_run(a)


if __name__ == "__main__":
    sys.exit(main())
