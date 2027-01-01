"""A stdio relay between an MCP client and an MCP server that logs every JSON-RPC line.

Usage: mcp_tap.py --log CALLS.jsonl [--cwd DIR] -- SERVER_COMMAND [ARGS...]

--cwd starts the server in DIR rather than the tap's own folder, so the harness can run its
agent in a run folder of its own while a relative path in the server command still names the
file the harness meant.

The eval harness hands an agent this command as its MCP server, so every request the agent
sends and every answer it gets lands in CALLS.jsonl, one line each:
{"t": seconds since the tap started, "dir": "in" (client to server) or "out", "msg": the frame}.
A line that is not JSON is logged as {"raw": the text}. Frames pass through unchanged, and stdout
carries nothing but the server's frames, so the client sees the server as if no tap were there.
The server's stderr is passed through to this process's stderr.

Ways it ends, each stopping the server:
- the client closes stdin: the server's stdin is closed, and it gets 10 s to exit before it is
  terminated, then killed;
- the server exits or closes stdout: the tap exits with its status, even while the client still
  holds stdin open;
- SIGTERM, SIGINT or SIGHUP to the tap: the server is terminated, then killed after 5 s;
- an error in the tap: the server is killed and the tap exits 1.

On every one of them the tap flushes stdout, closes the log and leaves through os._exit. The
thread that copies the client's lines can still be blocked in a read or a write then, and an
interpreter that shuts down while a thread holds a buffered stream's lock aborts (SIGABRT, with a
crash report and a dialog on macOS). That thread also reads stdin from the file descriptor with
os.read, so it never holds sys.stdin's lock at all.
"""

import argparse
import json
import os
import signal
import subprocess
import sys
import threading
import time
import traceback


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


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--log", required=True, help="JSONL file the frames are appended to")
    ap.add_argument("--cwd", help="the folder the server starts in; default the tap's own")
    ap.add_argument("command", nargs=argparse.REMAINDER, help="the server command, after --")
    a = ap.parse_args(argv)
    command = a.command[1:] if a.command[:1] == ["--"] else a.command
    if not command:
        ap.error("no server command after --")

    start = time.monotonic()
    log = open(a.log, "a", encoding="utf-8")
    log_lock = threading.Lock()
    log_closed = [False]

    def record(direction, line):
        text = line.decode("utf-8", "replace").rstrip("\r\n")
        if not text.strip():
            return
        try:
            entry = {"msg": json.loads(text)}
        except ValueError:
            entry = {"raw": text}
        entry["t"] = round(time.monotonic() - start, 4)
        entry["dir"] = direction
        with log_lock:
            if log_closed[0]:
                return
            log.write(json.dumps(entry) + "\n")
            log.flush()

    server = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd=a.cwd)
    out = sys.stdout.buffer

    def finish(code):
        """Leave with `code`: the server stopped, stdout flushed and the log closed, then
        os._exit, which skips the interpreter shutdown a blocked client thread would abort."""
        for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(s, signal.SIG_IGN)
        if server.poll() is None:
            server.kill()
            server.wait()
        try:
            out.flush()
        except (OSError, ValueError, RuntimeError):
            pass
        # A line the client thread is writing finishes first; a lock held past 5 s is given up on,
        # since every line is flushed as it is written.
        if log_lock.acquire(timeout=5):
            log_closed[0] = True
            log.close()
            log_lock.release()
        try:
            sys.stderr.flush()
        except (OSError, ValueError):
            pass
        os._exit(code)

    def stop_server(wait_s):
        if server.poll() is not None:
            return
        try:
            server.wait(timeout=wait_s)
            return
        except subprocess.TimeoutExpired:
            pass
        server.terminate()
        try:
            server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()

    def on_signal(signum, _frame):
        if server.poll() is None:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
        finish(128 + signum)

    for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(s, on_signal)

    def client_to_server():
        try:
            for line in raw_lines(0):
                record("in", line)
                server.stdin.write(line)
                server.stdin.flush()
        except (BrokenPipeError, OSError, ValueError):
            pass
        finally:
            try:
                server.stdin.close()
            except (OSError, ValueError):
                pass
            # The main thread reads the server's stdout until it closes; a server that does not
            # exit on its stdin closing is stopped here, so that read ends.
            stop_server(10)

    pump = threading.Thread(target=client_to_server, daemon=True)
    pump.start()
    code = 1
    try:
        try:
            for line in server.stdout:
                record("out", line)
                out.write(line)
                out.flush()
        except (BrokenPipeError, OSError):
            pass
        stop_server(10)
        code = server.returncode or 0
    except BaseException:
        traceback.print_exc()
        raise
    finally:
        finish(code)


if __name__ == "__main__":
    sys.exit(main())
