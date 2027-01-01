"""Your own recording of a tapped glass becomes an instrument, and plays the clip of tap_a_glass.py.

    python3 -I scripts/showcase/play_a_tap.py TAP.wav --as "My glass" --dry-run
    python3 -I scripts/showcase/play_a_tap.py TAP.wav --as "My glass" [--name SESSION]

The app reads a file for a script only from a folder that you allowed. Put the recording in a folder of
its own, then in the window open Settings > Files and assistants > Input folder…, choose that folder and press
Allow input folder. It lasts until the app closes. Without it this script says so and stops before a note. It never
copies the file somewhere else to get round that. The recording is not played: the synth makes every sound.

Before the ten seconds the app fits the tap to the synth, which takes a few seconds. The fitted sounds
stay in the app's list under the name you gave, and the next time the file is not read again. The dry
run does not read the file, so it cannot say whether the folder is allowed.

The rest is as in tap_a_glass.py, and run_player.py has each way the clip can end.
"""
import argparse
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run_player as rp  # noqa: E402
import tap_a_glass  # noqa: E402

NOT_ALLOWED = ("The app may not read that file yet. In the window open Settings > Files and assistants > Input folder…, "
               "choose the folder the recording is in, press Allow input folder, and start this again. Nothing was played.")


def learn(client, wav, name, out=sys.stdout):
    """Fit the recording. A file that is not there, and a folder that is not allowed, are each refused in one
    plain sentence. The app says the same of both."""
    rp.base.preflight(client)
    if not os.path.isfile(wav):
        raise rp.base.ToolError(f"There is no file {wav}. Nothing was played.")
    try:
        tap_a_glass.fit(client, os.path.abspath(wav), name, out)
    except rp.base.ToolError as e:
        if "Allow input folder" in str(e):
            raise rp.base.ToolError(NOT_ALLOWED) from e
        raise


def main(argv=None):
    ap = argparse.ArgumentParser(description="Your recording of a tap becomes an instrument")
    ap.add_argument("wav", help="a WAV of one tap, in the folder allowed in Settings")
    ap.add_argument("--as", required=True, dest="kept", help="the name its sounds are kept under")
    ap.add_argument("--dry-run", action="store_true", help="ask what each call would do and play nothing")
    ap.add_argument("--name", default=None, help="also record the clip with record_session, under this new name")
    a = ap.parse_args(argv)

    def go(client):
        kept = tap_a_glass.is_kept(client, a.kept)
        if a.dry_run and not kept:
            sys.stdout.write(f"nothing is kept under {a.kept} yet, so there is nothing to check. Nothing was read or played\n")
        elif a.dry_run:
            rp.dry_run(client, tap_a_glass.clip(a.kept))
        else:
            if not kept:
                learn(client, a.wav, a.kept)
            rp.play(client, tap_a_glass.clip(a.kept), a.name)
    rp.run(go)


if __name__ == "__main__":
    main()
