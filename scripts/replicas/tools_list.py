import json, os, shutil, socket, subprocess, sys, tempfile

BIN = sys.argv[1]
SRC_PRESETS = sys.argv[2]
OUT = sys.argv[3]

s = socket.socket()
s.bind(("127.0.0.1", 0))
port = s.getsockname()[1]
s.close()

presets = tempfile.mkdtemp(prefix="ps3300-presets-", dir=os.path.dirname(OUT))
for name in os.listdir(SRC_PRESETS):
    p = os.path.join(SRC_PRESETS, name)
    if os.path.isfile(p):
        shutil.copy(p, presets)

child = subprocess.Popen(
    [BIN, "--mcp-stdio", "--no-midi", "--port", str(port), "--presets-dir", presets],
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)


def send(v):
    child.stdin.write(json.dumps(v) + "\n")
    child.stdin.flush()


def wait(i):
    while True:
        line = child.stdout.readline()
        if not line:
            raise SystemExit("server closed stdout before id %d" % i)
        v = json.loads(line)
        if v.get("id") == i:
            return v


send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
    "protocolVersion": "2025-06-18", "capabilities": {},
    "clientInfo": {"name": "review", "version": "0"}}})
init = wait(1)
send({"jsonrpc": "2.0", "method": "notifications/initialized"})
send({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
tools = wait(2)["result"]["tools"]
child.stdin.close()
child.wait(timeout=20)

instr = (init.get("result") or {}).get("instructions") or ""
total = len(json.dumps(tools, separators=(",", ":")))
rows = sorted(((len(json.dumps(t, separators=(",", ":"))), len(t.get("description") or ""), t["name"]) for t in tools), reverse=True)
json.dump(tools, open(OUT, "w"))
print("tools", len(tools))
print("tools/list chars", total, "approx tokens", total // 4)
print("instructions chars", len(instr), "approx tokens", len(instr) // 4)
print("largest tools (json chars, description chars, name):")
for r in rows[:8]:
    print(" ", r)
print("descriptions over 2000 chars:", sum(1 for r in rows if r[1] > 2000))
shutil.rmtree(presets)
