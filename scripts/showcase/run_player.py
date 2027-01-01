"""What the clips that play through run_policy share: a call list with one run in it, its dry run,
and playing it on a running workstation (127.0.0.1:3300/mcp).

A clip is clip_player's Clip. One of its calls is run_policy, and "$job" in a later call is the job
that it started. About every half second the player looks at the job and at the synth's keyboard, so it
knows each way a clip can end:

- Not started. Something else plays, a Stage mode included, or the app refuses the run. What plays goes
  on: no PANIC is sent and no sound is put back, since nothing of the clip began.
- Done. The run is cancelled once its last sound is over, and the app puts back what the run moved.
- A person pressed a key on the synth. The run is cancelled in the same way. A sentence falls silent at
  once, and there the sound goes back when the key comes up, or after 30 s.
- The run ended by itself: the window took control, Call was opened, PANIC was pressed or the level
  guard stopped it. The app has put the sound back by then. The player sends nothing more to the run,
  and no PANIC, since a person may be playing.
- Anything else, Ctrl-C included: PANIC on a session of its own. That ends the run too. An answer to the
  start that got lost counts here, since the run may be on.

In each of them a recording that was started is stopped. All but Done end in an error that says what
happened.

A run makes no undo step and moves no tuning knob, and it does not start while a Stage mode is on, so
there is no mode to put back.
"""
import argparse
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import clip_player as cp  # noqa: E402

base = cp.base
LOOK_EVERY_S = 0.5
# No look is made this close to a call, or the call would wait for its answer.
LOOK_MARGIN_S = 0.2
# The app waits up to 30 s for a key to come up before it puts the sound back.
BACK_WITHIN_S = 35.0
OVER = ("done", "failed", "cancelled", "stopped")
# What get_job counts of a sentence that left the app late.
LATE = ("late_wakes", "changes_late", "frames_passed_over")


class KeyPressed(base.ToolError):
    """A person played the synth's own keyboard."""


class RunEnded(base.ToolError):
    """The run was over before the clip was."""


def filled(args, job):
    """`args` with "$job" replaced by the job the clip's run_policy started."""
    return {k: job if v == "$job" else v for k, v in args.items()}


def seconds_of_run(clip):
    """How long the clip's run is asked for: to the end of the clip and a little over, since the
    player cancels it. The governor counts all of it as sound."""
    at = next(c.at for c in clip.calls if c.tool == "run_policy")
    return round(clip.ends_at - at + 3.0, 1)


def arguments(clip, call, job=None):
    args = filled(call.args, job)
    return dict(args, duration_s=seconds_of_run(clip)) if call.tool == "run_policy" else args


def check(client, clip, call):
    """Have the app look at the policy a call starts or swaps in, and play nothing. None for a call with
    no policy of its own. update_policy has no dry run, so its policy is checked as a run's."""
    if "policy" not in call.args:
        return None
    return client.call("run_policy", {"policy": call.args["policy"], "duration_s": seconds_of_run(clip), "dry_run": True})


def dry_run(client, clip, out=sys.stdout):
    """Have every policy of the clip checked. Nothing plays and nothing is written."""
    out.write(f"{clip.name}: {clip.shows}\nOpen first: {clip.view}\nDry run: nothing plays and nothing is written.\n")
    results = []
    for c in clip.calls:
        answer = check(client, clip, c)
        if answer:
            results.append(answer)
        out.write(f"{c.at:6.2f} s  {c.tool:<21} {c.what}{': accepted' if answer else ' (not called in a dry run)'}\n")
    return results


def presses(client):
    """How many keys have gone down on the synth's own keyboard since the app started."""
    seen = client.call("get_synth_status_and_patch", {}).get("keyboard_notes_seen") or {}
    return sum(seen.get("note_ons", []))


def look(client, job, pressed):
    """Raise when a key went down on the synth or the run is over."""
    if presses(client) != pressed:
        raise KeyPressed("a key was pressed on the synth, so the clip made room for the player")
    if job:
        now = client.call("get_job", {"job_id": job})
        if now.get("state") != "running":
            raise RunEnded(f"the run ended early: {now.get('reason') or now.get('state')}")


def wait(client, at, job, pressed, clock, sleep):
    """Sleep until clock() reaches `at`, with a look now and then."""
    while at > clock():
        if at - clock() > LOOK_MARGIN_S:
            look(client, job, pressed)
        sleep(max(0.0, min(at - clock(), LOOK_EVERY_S)))


def ended_early(client, job):
    """RunEnded with the app's reason when the run is over, else None."""
    try:
        now = client.call("get_job", {"job_id": job})
    except base.ToolError:
        return None
    return RunEnded(f"the run ended early: {now.get('reason') or now['state']}") if now.get("state") in OVER else None


def end_run(client, job, clock, sleep, out):
    """Cancel the run, wait until the app has put back what it moved, and say how. Gives the job."""
    client.call("cancel_job", {"job_id": job})
    until = clock() + BACK_WITHIN_S
    while True:
        now = client.call("get_job", {"job_id": job})
        if now.get("state") in OVER:
            break
        if clock() > until:
            raise base.ToolError(f"the run has not ended {BACK_WITHIN_S:.0f} s after it was cancelled")
        sleep(0.1)
    result = (now.get("result") or {}).get("content") or {}
    back = (result.get("restored") or {}).get("between_midi_steps")
    out.write(f"what the run moved is back ({back or 'the app does not say how exactly'})\n")
    timing = result.get("timing") or {}
    late = {k: timing[k] for k in LATE if timing.get(k)}
    if late:
        out.write(f"part of it left the app late, so play it again: {late}\n")
    return now


def let_go(client, begun, out):
    """End what the clip began: PANIC only when its run may be on."""
    if "run_policy" in begun:
        base.clean_up(client, "record_session" in begun, out)
    else:
        cp.stop_recording(client, begun, out)


def play(client, clip, record=None, clock=time.monotonic, sleep=time.sleep, out=sys.stdout):
    """Play the clip, recorded as session `record` when one is named. The module's text has each way it
    ends. Gives the run's job as it ended."""
    base.preflight(client)
    cp.nothing_else_plays(client)
    # What is wrong with any policy of the clip, a sentence that is not there for one, is refused here,
    # before a note.
    for c in clip.calls:
        check(client, clip, c)
    pressed, stop_before = presses(client), cp.last_stop(client)
    begun, job = set(), None
    try:
        if record:
            cp.begin(client, "record_session", {"action": "start", "name": record, "include_mic": False}, begun)
        t0 = clock()
        for c in clip.calls:
            wait(client, t0 + c.at, job, pressed, clock, sleep)
            if c.tool == "run_policy":
                job = cp.begin(client, c.tool, arguments(clip, c), begun)["job_id"]
            else:
                client.call(c.tool, arguments(clip, c, job))
            out.write(f"{c.at:6.2f} s  {c.tool:<21} {c.what}\n")
            out.flush()
        wait(client, t0 + clip.ends_at, job, pressed, clock, sleep)
        look(client, job, pressed)
        stop = cp.last_stop(client)
        if stop is not None and stop != stop_before:
            raise base.ToolError(f"the level guard stopped the clip: {stop[1]} dBFS at the synth input. Turn the "
                                 "interface's input gain down and play it again")
        ended = end_run(client, job, clock, sleep, out)
        job = None
        begun.discard("run_policy")
        cp.stop_recording(client, begun, out)
        return ended
    except (Exception, KeyboardInterrupt) as e:
        # A call to a run that is over is refused for that alone, so the reason comes from the job.
        over = ended_early(client, job) if job and isinstance(e, base.ToolError) else None
        out.write(f"stopped: {cp.why(over or e)}\n")
        try:
            if over:
                begun.discard("run_policy")
            elif isinstance(e, KeyPressed) and job:
                end_run(client, job, clock, sleep, out)
                begun.discard("run_policy")
            let_go(client, begun, out)
        except (Exception, KeyboardInterrupt) as again:
            out.write(f"and the way back was cut short: {again}\n")
            let_go(client, begun, out)
        if over:
            raise over from e
        raise


def main(clip, argv=None):
    ap = argparse.ArgumentParser(description=clip.shows)
    ap.add_argument("--dry-run", action="store_true", help="ask what each call would do and play nothing")
    ap.add_argument("--name", default=None, help="also record it with record_session, under this new name")
    ap.add_argument("--print", action="store_true", dest="show", help="print the calls as JSON and connect to nothing")
    a = ap.parse_args(argv)
    if a.show:
        cp.main(clip, ["--print"])
        return
    run(lambda client: dry_run(client, clip) if a.dry_run else play(client, clip, a.name))


def run(what):
    """Connect, do it, and let go. What the app refuses is one line, not a traceback."""
    try:
        client = base.HttpClient()
    except OSError as e:
        raise SystemExit(f"the workstation does not answer on this computer: {e}. Start it first") from e
    try:
        what(client)
    except base.ToolError as e:
        raise SystemExit(str(e)) from e
    finally:
        client.close()
