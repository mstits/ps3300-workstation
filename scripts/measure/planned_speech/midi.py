"""Plan events as wire values and as a Standard MIDI File, a check for controls that trail their
note, a guard on what a file may write, and a separate scan of a written file.

An event is a tuple (seconds, kind, panel, what, value):

  (t, "on" or "off", panel 1 to 3, key, 0)             a note on that panel's MIDI channel
  (t, "cc", panel 1 to 3, field, value)                a panel knob in the app's units: a knob 0 to 1,
                                                       semitones, cents, a switch or a selector name
  (t, "cc", 0, "vol1" or "vol2" or "vol3", 0 to 127)   a mixer volume as its raw control value

The field names and encodings are the app's own (crates/ps3300-core/src/cc.rs and codec.rs). The
file is the kind play_midi_file plays with channel_routing true: LEFT, CENTER and RIGHT on MIDI
channels 1 to 3, the mixer on channel 1, one tick a millisecond.
"""
import struct

# Control number of each panel field this package can name.
PANEL_CC = {
    "fine_cents": 34, "coarse_semitones": 35, "sg_mod_mg1": 36, "cutoff": 39, "peak": 40,
    "em_attack": 45, "em_decay": 46, "em_sustain": 47, "em_release": 48,
    "reso_intensity": 50, "reso_1": 51, "reso_2": 52, "reso_3": 53, "amp_mod": 54, "mg1_freq": 55,
    "sg_waveform": 88, "mg1_waveform": 89, "scale": 90, "sg_mod_on": 92, "amp_mod_on": 95,
}
# Full travel either side of the middle value 64, in the field's own unit.
BIPOLAR = {"fine_cents": 100.0, "coarse_semitones": 7.0}
# Selector positions in control value order.
SELECT = {
    "sg_waveform": ["triangle", "sawtooth", "rectangle_1", "rectangle_2", "pulse", "pwm"],
    "scale": ["ft16", "ft8", "ft4", "ft2"],
    "mg1_waveform": ["triangle", "saw_1", "saw_2", "rectangle", "pink_noise", "white_noise"],
}
SWITCH = {"sg_mod_on", "amp_mod_on"}
MIXER_CC = {"vol1": 22, "vol2": 23, "vol3": 24}
TICK_S = 0.010


def control(t, panel, field, value):
    """A control change event: panel 1 to 3, or 0 for a mixer volume."""
    return (t, "cc", panel, field, value)


def note_on(t, panel, key):
    """The event that starts a key on a panel."""
    return (t, "on", panel, key, 0)


def note_off(t, panel, key):
    """The event that releases a key on a panel."""
    return (t, "off", panel, key, 0)


def _known(field):
    """Refuse a field this module has no control number for."""
    if field not in PANEL_CC and field not in MIXER_CC:
        raise ValueError(f"no control is known for the field {field!r}")


def to_cc(field, value):
    """The 7-bit control value that carries `value` for this field."""
    _known(field)
    if field in MIXER_CC:
        return int(min(127, max(0, round(value))))
    if field in SWITCH:
        return 127 if value else 0
    if field in SELECT:
        names = SELECT[field]
        if value not in names:
            raise ValueError(f"{field} has no position {value!r}")
        return round(names.index(value) * 127 / (len(names) - 1))
    if field in BIPOLAR:
        # 63 steps above the middle and 64 below it.
        share = max(-1.0, min(1.0, value / BIPOLAR[field]))
        return int(min(127, max(0, round(64.0 + share * (63.0 if share >= 0 else 64.0)))))
    return int(min(127, max(0, round(max(0.0, min(1.0, value)) * 127.0))))


def from_cc(field, cc):
    """What a 7-bit control value means for this field, in the field's own unit."""
    _known(field)
    if field in MIXER_CC:
        return cc
    if field in SWITCH:
        return cc >= 64
    if field in SELECT:
        names = SELECT[field]
        return names[min(len(names) - 1, cc * len(names) // 128)]
    if field in BIPOLAR:
        travel = BIPOLAR[field]
        return (cc - 64) / 63.0 * travel if cc >= 64 else (cc - 64) / 64.0 * travel
    return cc / 127.0


def quantize(events, start=None, lead_s=0.0):
    """What reaches the synth: control changes as 7-bit values, one value a control in each 10 ms
    slot, with a value the control already holds dropped. Notes keep their millisecond.

    The slots are counted on a grid moved `lead_s` early, as the events themselves were. So a
    control change planned on a frame keeps the millisecond its plan gave it, and leaves with the
    note it was planned with, not after it.

    start: {(panel, field): control value} that the setup patch has already set. lead_s: how early
    the events were sent, seconds.
    """
    held = dict(start or {})
    out = []
    changes = sorted((e for e in events if e[1] == "cc"), key=lambda e: e[0])
    slots = {}
    for t, _, panel, field, value in changes:
        slot = int(round((t + lead_s) / TICK_S))
        # The last value a control gets in a slot wins, in the place its first one took.
        slots.setdefault(slot, {})[(panel, field)] = to_cc(field, value)
    for slot in sorted(slots):
        for (panel, field), cc in slots[slot].items():
            if held.get((panel, field)) == cc:
                continue
            held[(panel, field)] = cc
            out.append(control(round(slot * TICK_S - lead_s, 3), panel, field, from_cc(field, cc)))
    for t, kind, panel, key, _ in events:
        if kind in ("on", "off"):
            out.append((round(t, 3), kind, panel, int(key), 0))
    # In one millisecond a release goes first and a start last, so a knob moves between them.
    order = {"off": 0, "cc": 1, "on": 2}
    out.sort(key=lambda e: (round(e[0], 4), order[e[1]]))
    return out


class LateControl(ValueError):
    """A file would move a panel's control just after starting a note on that panel."""


def late_controls(events):
    """The panel controls of quantized events that land 1 to 5 ms after a note-on of their panel,
    as (panel, note seconds, control seconds, field).

    A control planned with a note must leave before the note, or the note starts with the knobs
    where the last sound left them. A writer that put control changes back on the unmoved 10 ms
    grid would send them after their notes by the events' lead: this finds that, and
    plan.control_file() refuses such a file. A mixer volume is no panel control and is not looked
    at.
    """
    out = []
    for panel in (1, 2, 3):
        starts = sorted(e[0] for e in events if e[1] == "on" and e[2] == panel)
        changes = sorted((e[0], e[3]) for e in events if e[1] == "cc" and e[2] == panel)
        first = 0
        for t in starts:
            while first < len(changes) and changes[first][0] < t + 0.0005:
                first += 1
            at = first
            while at < len(changes) and changes[at][0] <= t + 0.0055:
                out.append((panel, t, changes[at][0], changes[at][1]))
                at += 1
    return out


class ProtectedControl(ValueError):
    """A file would write a control it must leave alone."""


# The player's own sound holds these controls at 10-bit positions between two 7-bit steps, so a
# control change could not put them back exactly afterwards. No file may write them.
# On every panel: PWM, DLPF MOD EXT, KBD VOLUME BALANCE, AMP MOD, MG2 FREQ and the twelve
# TEMPERAMENT pots.
NEVER_PANEL = {33, 44, 49, 54, 56} | set(range(57, 63)) | set(range(80, 86))
# LEFT's RESONANCE INT and RIGHT's CUTOFF, as (channel from 0, control).
NEVER = {(0, 50), (2, 39)}
# The three mixer volumes, the only controls under 29 a file may write.
MIXER_OK = {22, 23, 24}


def check_wire(channel, control_number):
    """Refuse a control change the file must not carry. `channel` counts from 0."""
    if control_number in MIXER_OK:
        if channel != 0:
            raise ProtectedControl("mixer volume off the global channel")
        return
    if control_number <= 28:
        raise ProtectedControl(f"mixer control {control_number} is not a volume")
    if control_number in NEVER_PANEL or (channel, control_number) in NEVER:
        raise ProtectedControl(f"control {control_number} on channel {channel + 1} cannot be put back exactly")


def _vlq(number):
    """A number as a MIDI variable-length quantity."""
    out = [number & 0x7F]
    number >>= 7
    while number:
        out.append((number & 0x7F) | 0x80)
        number >>= 7
    return bytes(reversed(out))


def _track(messages):
    """An MTrk chunk from (millisecond, order within it, bytes) messages."""
    messages = sorted(messages, key=lambda m: (m[0], m[1]))
    body = bytearray()
    last = 0
    for ms, _, raw in messages:
        body += _vlq(ms - last) + raw
        last = ms
    body += _vlq(0) + b"\xff\x2f\x00"
    return b"MTrk" + struct.pack(">I", len(body)) + bytes(body)


def smf_bytes(events):
    """Quantized events as a Standard MIDI File: format 1, a tempo track, then one track a panel.

    One tick is 1 ms (500 ticks a quarter at 120 BPM). Every control change passes check_wire
    first, so a protected control raises here and no bytes come back.
    """
    tracks = {0: [], 1: [], 2: []}
    for t, kind, panel, what, value in events:
        ms = int(round(t * 1000))
        if kind == "cc" and panel == 0:
            if what not in MIXER_CC:
                raise ValueError(f"panel 0 is the mixer and has no field {what!r}")
            check_wire(0, MIXER_CC[what])
            tracks[0].append((ms, 1, bytes([0xB0, MIXER_CC[what], to_cc(what, value)])))
        elif panel not in (1, 2, 3):
            raise ValueError(f"no panel {panel!r}")
        elif kind == "cc":
            if what not in PANEL_CC:
                raise ValueError(f"a panel has no field {what!r}")
            check_wire(panel - 1, PANEL_CC[what])
            tracks[panel - 1].append((ms, 1, bytes([0xB0 | (panel - 1), PANEL_CC[what], to_cc(what, value)])))
        elif kind == "on":
            tracks[panel - 1].append((ms, 2, bytes([0x90 | (panel - 1), what, 100])))
        elif kind == "off":
            tracks[panel - 1].append((ms, 0, bytes([0x80 | (panel - 1), what, 0])))
        else:
            raise ValueError(f"no event kind {kind!r}")
    tempo = _vlq(0) + b"\xff\x51\x03" + (500000).to_bytes(3, "big") + _vlq(0) + b"\xff\x2f\x00"
    data = b"MThd" + struct.pack(">IHHH", 6, 1, 4, 500) + b"MTrk" + struct.pack(">I", len(tempo)) + tempo
    for channel in (0, 1, 2):
        data += _track(tracks[channel])
    return data


def counts(events):
    """How much quantized events hold: notes, control changes, the time of the last event, and
    the most control changes in one 10 ms tick, which the app's sender takes at most 35 of."""
    last_ms = 0
    per_tick = {}
    for t, kind, _, _, _ in events:
        last_ms = max(last_ms, int(round(t * 1000)))
        if kind == "cc":
            tick = int(round(t / TICK_S))
            per_tick[tick] = per_tick.get(tick, 0) + 1
    return dict(notes=sum(1 for e in events if e[1] == "on"), ccs=sum(1 for e in events if e[1] == "cc"),
                seconds=round(last_ms / 1000, 3), most_ccs_in_a_tick=max(per_tick.values()) if per_tick else 0)


# The scan below shares nothing with the writer above: it walks the bytes itself and has its own
# list, so a mistake in the writer's tables or guard cannot hide from it.
# As (channel from 1, control): LEFT's RESONANCE INT, RIGHT's CUTOFF, PWM on LEFT and CENTER, and
# on every panel DLPF MOD EXT, KBD VOLUME BALANCE, AMP MOD, MG2 FREQ, the twelve TEMPERAMENT pots
# and the mixer's S&H clock and envelope times.
SCAN_PROTECTED = {(1, 50), (3, 39), (1, 33), (2, 33)} | {
    (channel, number)
    for channel in (1, 2, 3)
    for number in [44, 49, 54, 56] + list(range(57, 63)) + list(range(80, 86)) + [25, 26, 27, 28]
}


def read_messages(data):
    """Every channel message of a control file, track by track, as (tick, status, first data
    byte, second data byte or None).

    It reads the files this package writes: a 14-byte header, then tracks of channel messages
    and short meta events. It refuses anything else it would have to guess at.
    """
    if data[:4] != b"MThd" or len(data) < 14:
        raise ValueError("not a Standard MIDI File")
    tracks = []
    at = 14
    while at < len(data):
        if data[at:at + 4] != b"MTrk" or at + 8 > len(data):
            raise ValueError("a chunk after the header is not a track")
        length = struct.unpack(">I", data[at + 4:at + 8])[0]
        body = data[at + 8:at + 8 + length]
        if len(body) != length:
            raise ValueError("a track is cut short")
        tracks.append(_track_messages(body))
        at += 8 + length
    return tracks


def _track_messages(body):
    """The channel messages of one track's bytes, each with the tick it falls on."""
    out = []
    i = 0
    tick = 0
    status = 0
    try:
        while i < len(body):
            delta = 0
            while body[i] & 0x80:
                delta = (delta << 7) | (body[i] & 0x7F)
                i += 1
            tick += (delta << 7) | body[i]
            i += 1
            first = body[i]
            if first == 0xFF:
                if body[i + 2] & 0x80:
                    raise ValueError("a meta event longer than 127 bytes")
                i += 3 + body[i + 2]
                continue
            if first & 0x80:
                status = first
                i += 1
            kind = status & 0xF0
            if kind not in (0x80, 0x90, 0xA0, 0xB0, 0xC0, 0xD0, 0xE0):
                raise ValueError("a message that is not a channel message")
            if kind in (0xC0, 0xD0):
                out.append((tick, status, body[i], None))
                i += 1
            else:
                out.append((tick, status, body[i], body[i + 1]))
                i += 2
    except IndexError:
        raise ValueError("a track ends inside a message") from None
    return out


def scan(data):
    """A look at a written file before it plays, independent of the writer.

    Returns the controls it writes per channel (channels count from 1), the notes it starts per
    channel, and the protected controls among those written, which must be none.
    """
    written = set()
    notes = {}
    for track in read_messages(data):
        for _, status, first, second in track:
            kind = status & 0xF0
            channel = (status & 0x0F) + 1
            if kind == 0xB0:
                written.add((channel, first))
            elif kind in (0x90, 0x80):
                notes[channel] = notes.get(channel, 0) + (1 if kind == 0x90 and second > 0 else 0)
    channels = sorted({channel for channel, _ in written})
    return dict(controls={channel: sorted(number for ch, number in written if ch == channel) for channel in channels},
                notes=notes, protected=sorted(pair for pair in written if pair in SCAN_PROTECTED))
