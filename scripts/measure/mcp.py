"""Tiny MCP client for the workstation's HTTP endpoint. Usage: mcp.py TOOL JSON_ARGS"""
import json, sys, urllib.request
URL = "http://127.0.0.1:3300/mcp"
H = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
# How long a request waits for its answer, seconds. A tool call can run for minutes before it
# answers: calibrate_tuning with pot_gains on three panels at gap_ms 2000 plays 432 s of keys
# (session_tools.rs a_replay_expects_the_calibration_it_asks_for), plus up to 6 s of quiet wait a
# panel. Before 2026-12-10 every request waited 30 s, so a longer call read as "no answer from the
# server" while the server was still working. Session set-up, pings and the close answer at once.
TOOL_TIMEOUT_S = 600.0
QUICK_TIMEOUT_S = 30.0
def post(body, sid=None, timeout=None):
    """Send one JSON-RPC message. `timeout` defaults to TOOL_TIMEOUT_S for a tool call and
    QUICK_TIMEOUT_S for anything else."""
    if timeout is None:
        timeout = TOOL_TIMEOUT_S if body.get("method") == "tools/call" else QUICK_TIMEOUT_S
    h = dict(H)
    if sid: h["Mcp-Session-Id"] = sid
    r = urllib.request.urlopen(urllib.request.Request(URL, json.dumps(body).encode(), h), timeout=timeout)
    text = r.read().decode()
    sid = r.headers.get("Mcp-Session-Id", sid)
    for line in text.splitlines():
        if line.startswith("data:") and line[5:].strip():
            try: return json.loads(line[5:]), sid
            except ValueError: pass
    return (json.loads(text) if text.strip() else None), sid
def session():
    _, sid = post({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"probe","version":"0"}}})
    post({"jsonrpc":"2.0","method":"notifications/initialized"}, sid)
    return sid
def call(sid, tool, args, timeout=None):
    """Call a tool; `timeout` defaults to TOOL_TIMEOUT_S."""
    res, _ = post({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":args}}, sid,
                  TOOL_TIMEOUT_S if timeout is None else timeout)
    return res
def close(sid):
    """End the session. The server keeps a session's control lease until the session ends,
    so a client that exits without this locks other clients out for the idle limit."""
    if not sid:
        return
    try:
        urllib.request.urlopen(urllib.request.Request(URL, method="DELETE", headers={"Mcp-Session-Id": sid}), timeout=5).read()
    except OSError:
        pass
if __name__ == "__main__":
    sid = session()
    try:
        print(json.dumps(call(sid, sys.argv[1], json.loads(sys.argv[2] if len(sys.argv) > 2 else "{}")), indent=1)[:3000])
    finally:
        close(sid)
