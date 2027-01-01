# Resources and prompts

The server offers nine resources to read, three templates for saved takes, and five prompts.
Read the acoustic guide before designing a sound:

```json
{"method": "resources/read", "params": {"uri": "ps3300://knowledge/acoustic-guide"}}
```

The guide explains how the synth is wired and how to get common sounds out of it. Its last
section, Tool details, holds the full rules for every tool whose description was cut to fit.

## Resources

Every read takes the same form; only the `uri` changes. These are the nine reads:

```json
{"uri": "ps3300://knowledge/acoustic-guide"}
{"uri": "ps3300://unit/capabilities"}
{"uri": "ps3300://calibration/current"}
{"uri": "ps3300://live/patch"}
{"uri": "ps3300://knowledge/control-curves"}
{"uri": "ps3300://governor/state"}
{"uri": "ps3300://memory/taste"}
{"uri": "ps3300://synth/programs"}
{"uri": "ps3300://takes"}
```

| Resource | What it holds | Top-level fields |
| :--- | :--- | :--- |
| `knowledge/acoustic-guide` | The sound-design guide, as Markdown: the synth's layout, measured knob response, recipes, microtuning, cords, search, beats, policies, the atlas, sessions, a tool map, safety and Tool details. | (Markdown text) |
| `unit/capabilities` | What the synth said about itself, the MIDI mode, whether the MIDI worker runs, and facts measured on one unit: latency, MG1 rate, resonator laws. | `connection`, `worker`, `midi_refusal`, `device_inquiry`, `midi_mode`, `global_channel`, `panels`, `measured` |
| `calibration/current` | The latest `calibrate_tuning` result since the workstation started, the [unit profile](glossary.md#unit-profile), the correction each panel uses now, and the drift log. | `age_s`, `calibration`, `profile`, `corrections_in_use`, `drift` |
| `live/patch` | The live patch in musical units, with its name, cables and note swoop. The only resource you can subscribe to. | `patch_name`, `rationale`, `program_slot`, `edited_since_load`, `note_swoop`, `virtual_cables`, `patch` |
| `knowledge/control-curves` | Every measured knob law the physical units go through, with its points, the range measured, how values between and past them are read, and where each was measured. | `curves`, `how_read`, `cutoff_on_key`, `temperament_pot_law_in_use` |
| `governor/state` | The budget all sessions share, who has [control](glossary.md#control), and the jobs kept. | `governor`, `control`, `jobs` |
| `memory/taste` | The ratings `rate_sound` kept, best first, a count per tag, and the other atlases in the folder. Read only. | `ratings_in_atlas`, `explored_points`, `ratings`, `tags`, `other_atlases` |
| `synth/programs` | The program slots read since the workstation started, with their names, and the slots not read yet. Building it sends nothing to the synth. | `read`, `read_count`, `unread`, `unread_count` |
| `takes` | Visible WAV takes under `recordings/`, newest first, each with the URIs of its three take files. | `root`, `takes`, `total` |

Every URI starts with `ps3300://`. The guide is Markdown; every other resource is JSON.

## Follow the live patch

Subscribe to the live patch to hear about every change:

```json
{"method": "resources/subscribe", "params": {"uri": "ps3300://live/patch"}}
```

- The server reads the patch every 200 ms and sends `notifications/resources/updated` when it
  changed. A trajectory therefore gives at most five a second.
- The watch runs until `resources/unsubscribe` or the end of the session.
- On protocol 2026-07-28, ask for the same URI through `subscriptions/listen`. Only `--mcp-stdio`
  serves that protocol. Over HTTP, use `resources/subscribe` ([HTTP](clients.md#http)).
- A subscription to any other resource is refused.

## Read a saved take

Each take listed by `ps3300://takes` has an `id`, its path under `recordings/` without
`.wav`. Listing or reading microphone takes and WAVs with an unknown source requires
[Allow saved takes](clients.md#microphone-access). Recording permission is separate.

| Template | Returns |
| :--- | :--- |
| `ps3300://takes/{id}/audio.wav` | The WAV file as saved |
| `ps3300://takes/{id}/spectrogram.png` | A spectrogram with f0 in white, F1 in cyan and F2 in green |
| `ps3300://takes/{id}/analysis.json` | Notes with onset and release, vibrato, keys, formants, centroid, tilt and peak level |

Percent-encode the `id`, so `voice/voice-1` becomes `voice%2Fvoice-1`:

```json
{"uri": "ps3300://takes/voice%2Fvoice-1/analysis.json"}
```

The spectrogram and the analysis are the ones `capture_voice` makes. `render_take` draws them
again and can save them beside the take; see [Measuring](tools/measuring.md).

## Prompts

A prompt is a short script of tool calls with your arguments filled in. Ask for one with
`prompts/get`:

```json
{"method": "prompts/get", "params": {"name": "hum", "arguments": {"target": "line", "seconds": "8"}}}
```

Argument values may be strings or numbers. An unknown prompt, an unknown or missing argument, or a
value out of range is refused with what was wrong.

| Prompt | Scripts | Arguments |
| :--- | :--- | :--- |
| `hum` | Record a hum or sung line, turn it into a patch, a line or a gesture, and check it against the take. | `target`: `patch` (default), `line` or `gesture`. `seconds`: 0.5 to 30, default 6. `panels`: such as `1,2`, default `1,2,3`. |
| `match_reference` | Measure a reference WAV and the synth the same way, change the patch, search, and compare again. | Required: `reference_wav`, `ref_start_s`, `ref_end_s`, `midi` (48 to 96). `kind`: `held` (default) or `gesture`. `knobs`: up to 8, such as `panel_1.cutoff,panel_1.reso_1`. |
| `patch_bay_session` | Plan [physical cords](tools/cords.md) with the player, check the receiving controls and offer an optional audio test at supported inputs. | Required: `goal`. `cables`: a JSON array of cords as `suggest_patch_cables` takes them. |
| `explore_the_unknown` | Sweep MG1 into audio rate on one panel, read the FM sidebands, keep and rate what the person likes, and map the sounds around it. | Required: `panel` (1 to 3). `rates_hz`: 10 to 2000, default `32.5, 92.8, 261.5, 687`. `tags`. |
| `duet_with_me` | The synth answers each sung phrase with your line and a harmony part, or runs the talkbox policy while you play and sing. | `style`: `answer` (default) or `talkbox`. `rounds`: 1 to 12, default 4. `harmony`: -24 to 24 semitones, default -5. `duration_s` (talkbox): 1 to 600, default 120. |

One call for each of the other four:

```json
{"name": "match_reference", "arguments": {"reference_wav": "/path/to/original.wav", "ref_start_s": 1.2, "ref_end_s": 3.0, "midi": 57}}
{"name": "patch_bay_session", "arguments": {"goal": "MG1 of LEFT as vibrato on CENTER"}}
{"name": "explore_the_unknown", "arguments": {"panel": 2, "rates_hz": "92.8, 261.5"}}
{"name": "duet_with_me", "arguments": {"style": "talkbox", "duration_s": 60}}
```

A `gesture` span for `match_reference` lasts 0.05 to 30 s, as `compare_gesture` takes it.

## Limits

Takes and ratings:

- `audio.wav` returns a file of at most 64 MiB. A larger take is refused; `capture_last` keeps a
  shorter span.
- The spectrogram and the analysis cover a take's first 60 s.
- A read must resolve inside `recordings/` or the [input folder approved for this launch](clients.md#let-a-client-open-a-reference-file).
  Save folders grant no read access.
- `ps3300://takes` lists only files in `recordings/`. It shows up to 200 visible takes,
  newest first, and looks four folders deep. It skips links and dot files.
- `ps3300://memory/taste` lists at most 100 ratings. `query_atlas` reads the rest, and the points
  `explore_region` measured.

Calibration, prompts and the bridge:

- `ps3300://calibration/current` holds only runs since the workstation started; older ones are in
  the unit profile. The pots drift over hours, so an old calibration is a reason to run another.
- Prompts follow the tool profile. A profile lists a prompt only when it lists every tool the
  prompt's script can call. The core profile lists none of the five, since each calls a tool core
  hides, and `prompts/get` refuses each, naming those tools and `--tools all`. See
  [Tools](tools/README.md#the-core-profile).
- Through the stdio bridge, the window answers these requests when it runs, under the bridge's
  own profile. With no window the bridge answers them itself, under the same profile. See
  [Clients](clients.md).

## Sources

- [Knob laws](hardware.md#knob-laws) for the curves `knowledge/control-curves` serves
- [MIDI implementation](hardware.md#midi-implementation) for the program slots
- [Glossary](glossary.md)
