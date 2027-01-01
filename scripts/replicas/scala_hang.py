import json, os, select, shutil, socket, subprocess, sys, tempfile, time

BIN, SRC_PRESETS, SCRATCH = sys.argv[1], sys.argv[2], sys.argv[3]

s = socket.socket()
s.bind(("127.0.0.1", 0))
port = s.getsockname()[1]
s.close()
presets = tempfile.mkdtemp(prefix="ps3300-presets-", dir=SCRATCH)
for n in os.listdir(SRC_PRESETS):
    p = os.path.join(SRC_PRESETS, n)
    if os.path.isfile(p):
        shutil.copy(p, presets)

child = subprocess.Popen(
    [BIN, "--mcp-stdio", "--no-midi", "--port", str(port), "--presets-dir", presets],
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1)


def send(v):
    child.stdin.write(json.dumps(v) + "\n")
    child.stdin.flush()


def wait(i, timeout):
    end = time.time() + timeout
    while time.time() < end:
        r, _, _ = select.select([child.stdout], [], [], max(0.0, end - time.time()))
        if not r:
            break
        line = child.stdout.readline()
        if not line:
            return None
        v = json.loads(line)
        if v.get("id") == i:
            return v
    return None


def scl(bad_line):
    pitches = ["100.0", "200.0", "300.0", "400.0", bad_line, "600.0", "700.0", "800.0", "900.0", "1000.0", "1100.0", "2/1"]
    return "review\n12\n" + "\n".join(pitches) + "\n"


send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
    "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "review", "version": "0"}}})
assert wait(1, 20), "no initialize reply"
send({"jsonrpc": "2.0", "method": "notifications/initialized"})

# Control: a finite file must answer.
send({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "set_microtuning", "arguments": {
    "mode": "scala_scl", "dry_run": True, "scala_content": scl("500.0")}}})
t0 = time.time()
ctrl = wait(2, 20)
print("control (500.0): answered=%s in %.2fs isError=%s" % (ctrl is not None, time.time() - t0,
      None if ctrl is None else (ctrl.get("result") or {}).get("isError")))

# Plant: one 'inf' line.
send({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "set_microtuning", "arguments": {
    "mode": "scala_scl", "dry_run": True, "scala_content": scl("inf")}}})
t0 = time.time()
bad = wait(3, 15)
print("plant (inf): answered=%s after %.1fs" % (bad is not None, time.time() - t0))

# Does the server still answer something else while the plant runs?
send({"jsonrpc": "2.0", "id": 4, "method": "tools/list", "params": {}})
t0 = time.time()
after = wait(4, 10)
print("tools/list after plant: answered=%s in %.2fs" % (after is not None, time.time() - t0))

child.kill()
child.wait()
shutil.rmtree(presets)
