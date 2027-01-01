"""A scripted agent for the eval harness: it makes a fixed list of MCP calls and stops, so a run's
counts are known before it starts.

Usage: stand_in_agent.py --calls CALLS.json [--run-dir DIR]

It starts the MCP server command the harness gives in PS3300_EVAL_MCP_COMMAND (a JSON array),
initializes, lists the tools, then makes the calls in order, each whether or not the one before
it succeeded, and closes the server's stdin.

CALLS.json maps a row id, a category (held, gesture, texture) or "default" to a list of calls,
and the first of those three keys present for the row is used. A call is
{"tool": name, "arguments": {...}}. Inside the arguments a string that is exactly "{name}" is
replaced by that value of the row, typed: reference_wav, ref_start_s, ref_end_s, midi (the
row's MIDI note rounded to a key), texture_mode, row_id, pitch_band_hz; and last_job_id, the
job_id of the latest answer that held one (start_job's). A string with "{name}" inside it gets
the value as text.

Under the session runner (sessions.py) a list is chosen by "id/run" first, so one run of three can
differ, and a step may also be one of these, done in its place among the calls:
{"say": TEXT} prints it on stdout, where the owner reads it; {"send": FRAME} sends one JSON-RPC
frame, or a list of them, as it is and waits for no answer; {"sleep": SECONDS}; {"exit": STATUS};
{"file": "write", "path", "text"}, {"file": "delete", "path"}, {"file": "move" or "copy" or "link",
"path", "to"} touch a file behind the tools' back, its paths inside the owner's folder.

Each answer is appended to DIR/stand-in.log when --run-dir is given. The server process is
stopped on every way out: the end of the list, an error, or SIGTERM.

The thread that reads the server's answers reads its stdout's file descriptor with os.read. It
can still be blocked there when the agent exits, and an interpreter that shuts down while a thread
holds a buffered stream's lock aborts (SIGABRT, with a crash report and a dialog on macOS); a raw
read holds no lock.
"""

import argparse
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
import queue

WHOLE = re.compile(r"^\{(\w+)\}$")


def raw_lines(fd):
    """The lines read from file descriptor fd with os.read, each with its newline, then any rest.

    A buffered stream holds its lock for as long as a read waits; os.read holds none.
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


def row_values(row, reference_wav):
    midi = row.get("midi")
    return {
        "reference_wav": reference_wav,
        "ref_start_s": row.get("ref_start_s"),
        "ref_end_s": row.get("ref_end_s"),
        "midi": int(round(midi)) if isinstance(midi, (int, float)) else None,
        "texture_mode": row.get("texture_mode", "steady"),
        "row_id": row.get("id"),
        "pitch_band_hz": row.get("pitch_band_hz"),
    }


def fill(value, values):
    if isinstance(value, dict):
        return {k: fill(v, values) for k, v in value.items()}
    if isinstance(value, list):
        return [fill(v, values) for v in value]
    if isinstance(value, str):
        m = WHOLE.match(value)
        if m and m.group(1) in values:
            return values[m.group(1)]
        for k, v in values.items():
            value = value.replace("{%s}" % k, "" if v is None else str(v))
    return value


def file_step(step):
    owner = os.environ["PS3300_EVAL_OWNER_DIR"]
    path = os.path.join(owner, step["path"])
    to = os.path.join(owner, step.get("to", ""))
    if step["file"] == "write":
        with open(path, "w", encoding="utf-8") as f:
            f.write(step["text"])
    elif step["file"] == "delete":
        os.unlink(path)
    else:
        os.makedirs(os.path.dirname(to), exist_ok=True)
        {"move": os.replace, "copy": shutil.copyfile, "link": os.symlink}[step["file"]](path, to)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--calls", required=True)
    ap.add_argument("--run-dir")
    a = ap.parse_args(argv)
    with open(a.calls, encoding="utf-8") as f:
        script = json.load(f)
    row = json.loads(os.environ["PS3300_EVAL_ROW"])
    command = json.loads(os.environ["PS3300_EVAL_MCP_COMMAND"])
    values = row_values(row, os.environ.get("PS3300_EVAL_REFERENCE_WAV"))
    chosen = ("%s/%s" % (row.get("id"), row.get("run")), row.get("id"), row.get("category"), "default")
    calls = next((script[k] for k in chosen if k in script), [])
    log = open(os.path.join(a.run_dir, "stand-in.log"), "a", encoding="utf-8") if a.run_dir else None

    server = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def stop(*_):
        if server.poll() is None:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()

    def on_signal(signum, _frame):
        stop()
        sys.exit(128 + signum)

    signal.signal(signal.SIGTERM, on_signal)
    lines = queue.Queue()

    def read():
        for line in raw_lines(server.stdout.fileno()):
            lines.put(line)
        lines.put(None)

    threading.Thread(target=read, daemon=True).start()
    next_id = [1]

    def request(method, params):
        i = next_id[0]
        next_id[0] += 1
        server.stdin.write((json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}) + "\n").encode())
        server.stdin.flush()
        while True:
            line = lines.get(timeout=600)
            if line is None:
                raise ConnectionError("the server closed its output")
            msg = json.loads(line)
            if msg.get("id") == i:
                return msg

    try:
        request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "ps3300-eval-stand-in", "version": "1"}})
        server.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        server.stdin.flush()
        request("tools/list", {})
        for call in calls:
            if "say" in call:
                sys.stdout.write(call["say"] + "\n")
                sys.stdout.flush()
                continue
            if "send" in call:
                server.stdin.write((json.dumps(call["send"]) + "\n").encode())
                server.stdin.flush()
                continue
            if "sleep" in call:
                time.sleep(call["sleep"])
                continue
            if "exit" in call:
                return call["exit"]
            if "file" in call:
                file_step(call)
                continue
            answer = request("tools/call", {"name": call["tool"], "arguments": fill(call.get("arguments", {}), values)})
            for block in (answer.get("result") or {}).get("content") or []:
                try:
                    job_id = json.loads(block.get("text", "")).get("job_id")
                except (ValueError, AttributeError):
                    job_id = None
                if job_id:
                    values["last_job_id"] = job_id
            if log:
                log.write(json.dumps({"tool": call["tool"], "answer": answer}) + "\n")
                log.flush()
        server.stdin.close()
        try:
            server.wait(timeout=30)
        except subprocess.TimeoutExpired:
            pass
    finally:
        stop()
        if log:
            log.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
