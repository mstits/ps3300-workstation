"""Make an offline listening page. By default, compare the bundled PS-3300 recordings
and synthetic practice signals. Adding your own files replaces the hardware examples.
The page links WAVs in place. The builder never opens an audio device."""
import argparse
from html import escape
import json
import math
from pathlib import Path
import stat
import struct
import sys


ROOT = Path(__file__).resolve().parent.parent
# Shared with the Stage recorder. page() supplies the newline between sections.
TEMPLATES = ROOT / "assets" / "listening"
HEAD = (TEMPLATES / "head.html").read_text(encoding="utf-8").rstrip("\n")
FOOT = (TEMPLATES / "foot.html").read_text(encoding="utf-8").rstrip("\n")


def player(label, title, path, take=False, cue=None, warning="", *, keyboard=False, replay_from=None):
    path = Path(path).expanduser().resolve(strict=True)
    if path.suffix.lower() != ".wav" or not path.is_file():
        raise ValueError(f"Choose a WAV file. Got {path}")
    with path.open("rb") as f:
        h = f.read(12)
    if h[:4] != b"RIFF" or h[8:] != b"WAVE":
        raise ValueError(f"Missing WAV header in {path}")
    url = escape(path.as_uri(), quote=True)
    title, label = escape(title), escape(label)
    kind = "take" if take else "source"
    heading = f'<div class="legend">{label}</div><h3>{title}</h3>'
    if keyboard:
        heading += f'<small>{escape(path.parent.name)}</small>'
    if warning:
        heading += f'<small class="warning">{escape(warning)}</small>'
    controls = ""
    if replay_from is not None:
        action = "Play from start" if replay_from == 0 else f"Play from {replay_from:g} s"
        controls = (f'<button type="button" data-start="{replay_from}" '
                    f'aria-label="{action} · {label} {title}">{action}</button>')
    elif cue:
        start, seconds = cue
        action = f"Play first {seconds:g} s" if start == 0 else f"Play {seconds:g} s from {start:g} s"
        if keyboard:
            action = action.replace(" s", "&nbsp;s")
        controls = (f'<button type="button" data-start="{start}" data-seconds="{seconds}" '
                    f'aria-label="Play {label} {title} from {start:g} seconds for {seconds:g} seconds">'
                    f'{action}</button>')
        if keyboard and seconds >= 8:
            controls += '<div class="parts">'
            for offset in (0, 3, 6):
                controls += (f'<button type="button" data-part data-start="{start + offset}" data-seconds="2" '
                             f'aria-label="Play {label} {title}, {offset} to {offset + 2} seconds from cue">'
                             f'{offset} to {offset + 2} s</button>')
            controls += '</div>'
    return (f'<article class="{kind}"><div>{heading}</div>{controls}'
            f'<div><small role="status"></small>'
            f'<audio controls preload="none" aria-label="{label} {title}" src="{url}"></audio>'
            f'<small><a href="{url}">{escape(path.name)}</a></small></div></article>')


SONGS = (("dona", "Dona Nobis Pacem", "Compare the first consonant and the length of the first vowel."),
         ("caro", "Caro Mio Ben", "Follow the pitch into the next note. When does the vibrato start?"))
SINGERS = (("f1", "female1", "Soprano"), ("m1", "male1", "Baritone"))


def bundled(path):
    # A reduced export can omit groups. Never discover other WAVs by scanning
    # a folder or follow a link from the sample library to a private recording.
    # The library itself may be reached through a link, as /var is on a Mac.
    return path.is_file() and path.resolve() == ROOT.resolve() / path.relative_to(ROOT)


def hardware_examples(practice):
    folder = ROOT / "docs/audio"
    links, sections = [], []

    def group(slug, title, note, tracks, start=0):
        files = [(name, folder / f"{stem}.wav") for name, stem in tracks]
        if not all(bundled(path) for _, path in files):
            return
        links.append(f'<a href="#{slug}">{title}</a>')
        sections.extend([f'<h2 id="{slug}">{title}</h2>', f"<p>{note}</p>",
                         '<section class="duet">' if len(files) == 2 else '<section class="trio">'])
        for name, path in files:
            sections.append(player(title, name, path, take=True, replay_from=start))
        sections.append("</section>")

    group("release", "Release",
          "LEFT alone. Hear a longer fade, then a new take at the original setting.",
          [("Original · 717", "release-home"), ("Gentle fade · 870", "release-long"),
           ("Restored · 717", "release-return")])
    group("resonator", "Resonator 1",
          "LEFT alone. Listen for a darker middle take. The numbers are dial settings in 10-bit steps.",
          [("Original · 540", "resonator-home"), ("Lower · 221", "resonator-low"),
           ("Restored · 540", "resonator-return")])
    for voice, _, name in SINGERS:
        group(f"spoken-{voice}", f"{name} · {voice}",
              "Three panels. A spoken VocalSet phrase moved the controls. "
              "You hear the instrument alone. The buttons skip 1.8 seconds of lead-in.",
              [("A · Standard", f"spoken-{voice}-a"), ("B · Personal survey", f"spoken-{voice}-b")], 1.8)
    group("characters", "One key, two characters",
          "Chirp · Held C6. Compare the short bursts with the spaces between the slower bends. "
          "Both are direct synth recordings, with no spoken input.",
          [("Bright", "bright"), ("Low", "low")])
    if not sections:
        return []
    if practice:
        links.append('<a href="#practice">Practice</a>')
    return ['<nav aria-label="Jump to a comparison">', *links, '</nav>',
            '<p>Recordings from one PS-3300 FS. Each group has a fixed listening gain.</p>',
            *sections]


def keyboard_take(session):
    folder = Path(session).expanduser()
    if not folder.is_dir():
        if folder.name != "synth.wav":
            raise ValueError("Choose a recording folder or its synth.wav for --keys.")
        folder = folder.parent
    if folder.is_symlink():
        raise ValueError(f"Choose the original session folder. {folder} is a link.")
    folder = folder.resolve(strict=True)
    path, manifest = folder / "synth.wav", folder / "manifest.json"
    for entry in (manifest, path):
        meta = entry.lstat()
        if not stat.S_ISREG(meta.st_mode) or meta.st_nlink != 1:
            raise ValueError(f"Use the original {entry.name} in {folder}. Links and special files cannot be used.")
    info = json.loads(manifest.read_text(encoding="utf-8"))
    if (not isinstance(info, dict) or info.get("format") != "ps3300-session"
            or type(info.get("version")) is not int or info["version"] != 1
            or info.get("state") != "stopped" or info.get("name") != folder.name
            or not isinstance(info.get("stems"), list) or not all(isinstance(s, dict) for s in info["stems"])):
        raise ValueError(f"Choose a finished recorder session with its original folder name. Check {manifest}")
    # The recorder stores bare filenames. A second claim can alias the
    # real synth track on a case-insensitive volume. Never follow a stem path.
    tracks = []
    for stem in info["stems"]:
        name, file = stem.get("name"), stem.get("file")
        if not isinstance(name, str) or not isinstance(file, str) or not file or Path(file).name != file:
            raise ValueError(f"Choose the original session with plain track filenames. Check {manifest}")
        if name.lower() == "synth" or file.lower() == path.name:
            tracks.append(stem)
    if len(tracks) != 1 or tracks[0]["name"] != "synth" or tracks[0]["file"] != path.name:
        raise ValueError(f"Expected a single synth track named synth.wav in {manifest}")
    track = tracks[0]
    count, rate, lost = (track.get(k) for k in ("samples", "sample_rate", "lost_samples"))
    if (not all(type(n) is int for n in (count, rate, lost)) or min(count, rate) <= 0 or lost < 0
            or type(track.get("reached_cap")) is not bool
            or (track.get("trouble") is not None and not isinstance(track["trouble"], str))):
        raise ValueError(f"Invalid synth track details in {manifest}")
    # FileTake writes mono 32-bit float WAVEFORMATEXTENSIBLE using hound.
    with path.open("rb") as f:
        h = f.read(68)
    if (len(h) != 68 or h[:4] != b"RIFF" or h[8:16] != b"WAVEfmt "
            or int.from_bytes(h[4:8], "little") != 60 + count * 4
            or struct.unpack_from("<IHHIIHHHH", h, 16) != (40, 0xfffe, 1, rate, 4 * rate, 4, 32, 22, 32)
            or h[44:64] != bytes.fromhex("0300000000001000800000aa00389b71") + b"data"
            or int.from_bytes(h[64:], "little") != count * 4 or path.stat().st_size != 68 + count * 4):
        raise ValueError(f"Synth WAV layout or length disagrees with the recorder session in {folder}")
    faults = []
    if lost:
        faults.append(f"{lost} lost samples")
    trouble = track.get("trouble")
    if trouble is not None:
        # Match Stage's warning labels without copying free-form device details.
        known = [label for label in ("input gap", "stream error") if label in trouble]
        faults.extend(known or ["input trouble"])
    if track["reached_cap"]:
        faults.append("recording limit reached")
    return path, count / rate, ("Check timing · " + " · ".join(faults) if faults else "")


def page(full=None, pairs=(), voices=(), cues=(), titles=(), *, songs=False, keys=(), keys_cues=()):
    if cues and len(cues) != len(pairs):
        raise ValueError("Give one --cue per --pair, in the same order, or omit all cues.")
    if titles and len(titles) != len(pairs):
        raise ValueError("Give one --title per --pair, in the same order, or omit all titles.")
    if keys_cues and len(keys_cues) != len(keys):
        raise ValueError("Give one --keys-cue per --keys in order, or omit all keyboard cues.")
    out = [HEAD]
    if not keys:
        out.append('<div class="transport"><button type="button" data-stop aria-keyshortcuts="Escape">'
                   'Stop</button><output data-playing aria-live="polite">Ready</output></div>')
    back = '<a href="#songs">Back to comparisons</a>' if songs else ""
    if songs:
        if not full:
            raise ValueError("Choose a local VocalSet collection with --vocalset-full to use --songs.")
        links = [("returns", "PS-3300 returns")] if pairs else []
        links += [(voice, f"Row · {name}") for voice, _, name in SINGERS]
        links += [(slug, title) for slug, title, _ in SONGS]
        out += ['<nav id="songs" aria-label="Jump to a comparison">',
                *(f'<a href="#{slug}">{title}</a>' for slug, title in links), "</nav>",
                "<p>The singers are original voice references. Try the opening five seconds, "
                "then use the controls for the whole performance. Each singer sets their own pace.</p>"]
    for i, (source, a, b) in enumerate(pairs, start=1):
        timing = [None] * 3
        if cues:
            *starts, seconds = cues[i - 1]
            if (not math.isfinite(seconds) or seconds <= 0
                    or any(not math.isfinite(t) or t < 0 for t in starts)):
                raise ValueError("Use nonnegative cue times and a positive duration in seconds.")
            timing = [(t, seconds) for t in starts]
        title = escape(titles[i - 1]) if titles else "Compare a phrase"
        anchor = ' id="returns"' if i == 1 else ""
        out += [f"<h2{anchor}>{i:02} &nbsp; / &nbsp; {title}</h2>",
                "<p>Compare the first vowel, the pauses and the way the last sound ends. "
                "The returns may include extra time before and after the phrase. "
                "A and B are your file choices. Use Compare takes in the app to check the logs.</p>",
                "<section>", player(f"Reference · {i:02}", "Original phrase", source, cue=timing[0]),
                player(f"Return A · {i:02}", "First take", a, True, timing[1]),
                player(f"Return B · {i:02}", "Second take", b, True, timing[2]), "</section>", back]
    for i, (label_a, folder_a, label_b, folder_b) in enumerate(keys):
        if not label_a.strip() or not label_b.strip():
            raise ValueError("Give each keyboard take a label.")
        a, length_a, fault_a = keyboard_take(folder_a)
        b, length_b, fault_b = keyboard_take(folder_b)
        if a.samefile(b):
            raise ValueError("Choose two different synth recordings.")
        t, u, seconds = keys_cues[i] if keys_cues else (0, 0, min(5, length_a, length_b))
        if (not all(math.isfinite(x) for x in (t, u, seconds)) or min(t, u) < 0 or seconds <= 0
                or t + seconds > length_a or u + seconds > length_b):
            raise ValueError("Choose a positive --keys-cue duration that fits both takes from their start times.")
        out += [f'<div class="keys-heading"><h2>Keyboard takes / {i + 1:02}</h2>'
                '<button type="button" data-stop>Stop</button></div>',
                "<p>Check the session folders against your notes. The character names are your labels.</p>"]
        if seconds >= 8:
            out.append("<p>Shortcuts count from each cue. In the exercise, compare C6 alone (0‑2&nbsp;s), "
                       "all three keys (3‑5&nbsp;s) and C6 again (6‑8&nbsp;s).</p>")
        out += ['<section class="keyboard">', player("Take A", label_a, a, True, (t, seconds), fault_a, keyboard=True),
                player("Take B", label_b, b, True, (u, seconds), fault_b, keyboard=True), "</section>", back]
    if voices:
        out += ["<h2>Your voice references</h2>", "<section>"]
        for i, path in enumerate(voices, start=1):
            out.append(player("Voice reference", f"Phrase {i:02}", path))
        out.append("</section>")
    if full:
        full = Path(full).expanduser()
        for voice, folder, name in SINGERS:
            singer = full / folder
            out += [f'<h2 id="{voice}">{name} &nbsp; / &nbsp; Row, Row, Row Your Boat</h2>',
                    "<p>Listen for the same words spoken, sung straight and sung with vibrato. "
                    "Try one as a source in Find a Sound → WAV.</p>", "<section>"]
            for version, title in (("spoken", "Spoken"), ("straight", "Sung"), ("vibrato", "With vibrato")):
                path = singer / "excerpts" / version / f"{voice}_row_{version}.wav"
                out.append(player("Voice reference", f"{name} · {title}" if songs else title,
                                  path, cue=(0, 5) if songs else None))
            out += ["</section><section>"]
            for vowel in "aiu":
                path = singer / "long_tones" / "straight" / f"{voice}_long_straight_{vowel}.wav"
                out.append(player("Held vowel", f"{name} / {vowel}", path))
            out += ["</section>", back]
        if songs:
            for slug, title, listen in SONGS:
                out += [f'<h2 id="{slug}">{title}</h2>', f"<p>{listen}</p>"]
                for voice, folder, name in SINGERS:
                    out.append('<section class="duet">')
                    for version, technique in (("straight", "Straight"), ("vibrato", "Vibrato")):
                        path = full / folder / "excerpts" / version / f"{voice}_{slug}_{version}.wav"
                        out.append(player(f"Voice reference · {title}", f"{name} · {technique}", path, cue=(0, 5)))
                    out.append("</section>")
                out.append(back)
    practice = []
    for stem, name, cue in (("sing1", "A late vowel", (18.4, 6.2)),
                            ("sing1b", "Three pitches", (14.1, 9.9)),
                            ("paired_A", "Vowels and hiss", (5.8, 4.6))):
        path = ROOT / "corpus" / "voice" / (stem + ".wav")
        if bundled(path):
            practice.append(player("Test signal", name, path, cue=cue))
    if not (full or pairs or voices or keys):
        examples = hardware_examples(practice)
        if not examples and not practice:
            raise ValueError("No bundled examples found. Choose a local WAV with --voice.")
        out.extend(examples)
    if practice:
        out += ['<h2 id="practice">Synthetic practice signals</h2>',
                "<p>These computer-generated vowels and consonants are test inputs. "
                "Use a phrase button to skip the quiet opening.</p>", "<section>", *practice, "</section>"]
    out += ["<p>Keep this page private. It contains paths to the selected files on this computer.</p>", FOOT]
    return "\n".join(out)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--vocalset-full", type=Path, help="local VocalSet FULL directory")
    p.add_argument("--songs", action="store_true", help="with --vocalset-full, add two more songs and five-second cues")
    p.add_argument("--voice", action="append", type=Path, help="add a spoken or sung WAV, repeat for more")
    p.add_argument("--pair", action="append", nargs=3, metavar=("SOURCE", "SYNTH_A", "SYNTH_B"),
                   help="add three existing WAVs in listening order, repeat for another set")
    p.add_argument("--cue", action="append", type=float, nargs=4, metavar=("SOURCE", "A", "B", "LENGTH"),
                   help="add phrase buttons with three start times and a duration, in seconds, once per pair")
    p.add_argument("--title", action="append", help="give each --pair a heading, in order")
    p.add_argument("--keys", action="append", nargs=4, metavar=("LABEL_A", "SESSION_A", "LABEL_B", "SESSION_B"),
                   help="compare two different finished keyboard recordings by original folder or synth.wav, with your own labels")
    p.add_argument("--keys-cue", action="append", nargs=3, type=float, metavar=("A", "B", "LENGTH"),
                   help="two starts and one duration in seconds per --keys (default up to the first five seconds)")
    p.add_argument("--out", type=Path, default=ROOT / "target" / "listening-room.html")
    args = p.parse_args()
    if args.out.suffix.lower() != ".html":
        p.error("Choose a new .html file.")
    try:
        content = page(args.vocalset_full, args.pair or [], args.voice or [], args.cue or [], args.title or [],
                       songs=args.songs, keys=args.keys or [], keys_cues=args.keys_cue or [])
        args.out.parent.mkdir(exist_ok=True, parents=True)
        with args.out.open("x", encoding="utf-8") as f:
            f.write(content)
    except (OSError, ValueError) as error:
        p.error(str(error))
    sys.stderr.write(f"Open {args.out.resolve()} locally. No audio copied.\n")


if __name__ == "__main__":
    main()
