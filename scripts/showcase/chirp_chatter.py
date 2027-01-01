"""Five keys in ten seconds on Chirp, from calm to wild. Each key wakes a creature with its own temper.

    python3 -I scripts/showcase/chirp_chatter.py --dry-run
    python3 -I scripts/showcase/chirp_chatter.py [--name SESSION]

It needs the app running with the synth connected in multi-channel mode, and no Stage mode on. Open
Stage in the window first. While it plays, Stage lights CHIRP and draws the pitch and the energy.

The run is a policy of its own under Chirp's name: Chirp's character on LEFT, with a switch holding the
keys. Chirp takes its pitch from the key. How wild it is comes from the time here, a stretch for each
key. Before each new key the old one goes up, so that every creature starts a phrase of its own. The
phrases are made as they play, so no two takes are alike.

run_player.py has each way the clip can end.
"""
import collections
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run_player as rp  # noqa: E402

LENGTH_S = 10.0
# The silence before a key goes down. The swap to it is sent at its start.
GAP_S = 0.2

Creature = collections.namedtuple("Creature", "key at ends calm wild what")
CREATURES = (
    Creature(90, 0.0, 2.3, 0.05, 0.15, "a small one, hardly awake"),
    Creature(72, 2.5, 4.5, 0.30, 0.40, "a big one, in no hurry"),
    Creature(84, 4.7, 6.6, 0.55, 0.65, "a curious one"),
    Creature(66, 6.8, 8.2, 0.75, 0.85, "the biggest, and it is annoyed"),
    Creature(94, 8.4, 10.0, 0.95, 1.00, "the smallest, gone wild"),
)

# The sound that Chirp mode sets on LEFT, with CENTER and RIGHT at rest and at volume 0.
SETUP = rp.cp.whole_sound([{
    "sg_waveform": "triangle", "scale": "ft2", "sg_mod_on": True, "cutoff": 0.6, "peak": 0.0, "em_attack": 0.0,
    "em_decay": 1.0, "em_sustain": 1.0, "em_release": 0.1, "mg1_freq": 0.5615226626396179}, {}, {}], (0.0, 0.0, 0.0), tuning=False)


def energy_range(c):
    """The run's seconds that stand for energy 0 and 1, so that it goes from `calm` to `wild` while the
    creature talks."""
    whole = (c.ends - c.at) / (c.wild - c.calm)
    start = c.at - c.calm * whole
    return [round(start, 3), round(start + whole, 3)]


def policy(c):
    # A new switch name for each key: it starts off, so the character starts a new phrase when it goes on.
    switch = f"key_{c.key}"
    return {
        "name": "chirp", "description": "Five keys on Chirp, from calm to wild", "setup": SETUP,
        "rules": [{"id": "rest", "input": "time_s", "map": {"kind": "linear", "from": [0, 1], "to": [0, 0]},
                   "target": {"field": "ch_volume", "panels": [2, 3]}}],
        "switches": [{"id": switch, "input": "time_s", "on_at": c.at, "off_at": round(c.at - 0.05, 3), "hold_ms": 0,
                      "smoothing_ms": 0, "notes": {"panel": 1, "keys": [c.key]}}],
        "character": {"name": "chirp", "panel": 1, "energy_input": {"input": "time_s", "from": energy_range(c)},
                      "when": {"switch": switch, "on": True}},
    }


def clip():
    first, *rest = CREATURES
    calls = [rp.cp.Call(0.0, "run_policy", {"policy": policy(first)}, first.what)]
    calls += [rp.cp.Call(round(c.at - GAP_S, 3), "update_policy", {"job_id": "$job", "policy": policy(c)}, c.what)
              for c in rest]
    return rp.cp.Clip("chirp_chatter", "Five keys on Chirp, from calm to wild", "Stage", calls, LENGTH_S)


if __name__ == "__main__":
    rp.main(clip())
