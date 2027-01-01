"""A scripted MCP server over stdio for the eval harness's own test: it answers like the PS-3300
server in shape, with distances fixed by a script, so the harness's counts and its accept rule
can be checked against known numbers with no synth and no app.

Usage: stand_in_server.py --script SCRIPT.json

SCRIPT.json:
  {"tools": {name: {"readOnlyHint": bool}, ...},
   "distances": {reference file name: {"take": d, "null": n}, ...},
   "offset": {"patch": semitones, "init": semitones},
   "refusals": {reference file name: text, ...},
   "verdicts": {reference file name: verdict, ...}}

- tools/list lists the script's tools with their annotations; a call to any other tool gets a
  JSON-RPC error (method not found's code, as an unknown tool gets).
- A call whose arguments hold "_fail" gets a result with isError true and that text.
- measure and compare_gesture with a reference_wav whose file name is in `refusals` get a result
  with isError true and that text, as the tool refuses a reference span.
- measure and compare_gesture with a reference_wav answer with the distance for that file's name:
  `take` plus 0.1 times (this process's take count mod 3) for each take, or `null` once an
  apply_semantic_patch named "Init Program" has come (and until another apply). measure answers
  summary.repeats with one value per repeat (default 1), expect_offset_semitones from `offset`
  and notes, one per note given, each with reference.verdict from `verdicts` (default "ok");
  with texture and notes, summary.band_level_rms_db and flatness_rms (a tenth of the distance);
  with texture and no notes, the reference only. compare_gesture answers
  comparison.pitch_rms_semitones and level_rms_db.
- start_job runs its tool's call as above at once and answers {"job_id"}; get_job with that id
  answers state "done" with result {"is_error": false, "content": the answer}, or state
  "failed" with is_error true and the text when the call failed.
- Every other listed tool answers {"ok": true}.

It exits when stdin closes.
"""

import argparse
import json
import os
import sys


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--script", required=True)
    a = ap.parse_args(argv)
    with open(a.script, encoding="utf-8") as f:
        script = json.load(f)
    tools = script.get("tools", {})
    distances = script.get("distances", {})
    offset = script.get("offset", {"patch": 0, "init": 0})
    refusals = script.get("refusals", {})
    verdicts = script.get("verdicts", {})
    state = {"init": False, "takes": 0}
    jobs = {}

    def distance(path):
        d = distances.get(os.path.basename(path or ""))
        if d is None:
            return 50.0
        if state["init"]:
            return d["null"]
        v = d["take"] + 0.1 * (state["takes"] % 3)
        state["takes"] += 1
        return round(v, 3)

    def answer(name, args):
        if name == "apply_semantic_patch":
            state["init"] = args.get("patch_name") == "Init Program"
            return {"applied": args.get("patch_name")}
        if name == "measure" and args.get("reference_wav"):
            texture = args.get("texture")
            if texture is not None and not args.get("notes"):
                return {"mode": texture.get("mode"), "played": None, "reference": {}}
            if texture is not None:
                d = distance(args["reference_wav"])
                return {"mode": texture.get("mode"), "texture": {}, "summary": {"band_level_rms_db": d, "flatness_rms": round(d / 10, 4)}}
            per_take = [distance(args["reference_wav"]) for _ in range(int(args.get("repeats") or 1))]
            verdict = verdicts.get(os.path.basename(args["reference_wav"]), "ok")
            return {"expect_offset_semitones": offset["init"] if state["init"] else offset["patch"],
                    "notes": [{"key": n.get("midi"), "reference": {"verdict": verdict}} for n in args.get("notes") or []],
                    "summary": {"repeats": {"takes": len(per_take), "harmonic_err_db_per_take": per_take}}}
        if name == "compare_gesture" and args.get("reference_wav"):
            d = distance(args["reference_wav"])
            return {"comparison": {"pitch_rms_semitones": d, "level_rms_db": d}}
        return {"ok": True}

    def outcome(name, args):
        """(ok, the answer's text) of one call."""
        if "_fail" in args:
            return False, str(args["_fail"])
        ref = args.get("reference_wav")
        if name in ("measure", "compare_gesture") and isinstance(ref, str) and os.path.basename(ref) in refusals:
            return False, refusals[os.path.basename(ref)]
        if name == "start_job":
            ok, text = outcome(args.get("tool"), args.get("arguments") or {})
            job_id = "job-%d" % (len(jobs) + 1)
            jobs[job_id] = (ok, text)
            return True, json.dumps({"job_id": job_id, "tool": args.get("tool")})
        if name == "get_job" and args.get("job_id") in jobs:
            ok, text = jobs[args["job_id"]]
            content = json.loads(text) if ok else text
            return True, json.dumps({"job_id": args["job_id"], "state": "done" if ok else "failed",
                                     "result": {"is_error": not ok, "content": content}})
        return True, json.dumps(answer(name, args))

    out = sys.stdout
    for line in sys.stdin:
        if not line.strip():
            continue
        msg = json.loads(line)
        if "id" not in msg:
            continue
        method, params, i = msg.get("method"), msg.get("params") or {}, msg["id"]
        if method == "initialize":
            result = {"protocolVersion": params.get("protocolVersion", "2025-06-18"), "capabilities": {"tools": {}},
                      "serverInfo": {"name": "ps3300-stand-in", "version": "1"}}
        elif method == "tools/list":
            result = {"tools": [{"name": n, "inputSchema": {"type": "object"}, "annotations": ann} for n, ann in tools.items()]}
        elif method == "tools/call":
            name, args = params.get("name"), params.get("arguments") or {}
            if name not in tools:
                out.write(json.dumps({"jsonrpc": "2.0", "id": i, "error": {"code": -32602, "message": "tool not found"}}) + "\n")
                out.flush()
                continue
            ok, text = outcome(name, args)
            result = {"content": [{"type": "text", "text": text}], "isError": not ok}
        else:
            result = {}
        out.write(json.dumps({"jsonrpc": "2.0", "id": i, "result": result}) + "\n")
        out.flush()
    return 0


if __name__ == "__main__":
    sys.exit(main())
