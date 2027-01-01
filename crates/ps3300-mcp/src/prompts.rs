//! The MCP prompts: short scripts of tool calls for five workflows, with the arguments a
//! client fills. Each one is written against the tools as they are; one test checks that every
//! tool a script names is one the server routes, and another that every argument name it reads
//! is declared.
//!
//! A tool profile lists a prompt only when it lists every tool the prompt's script can name
//! (`Def::tools`, held to the scripts by a test): a client of the core profile that followed a
//! script naming a tool core hides would be refused partway. Under core, prompts/get refuses such
//! a prompt, naming the tools it needs and the flag that lists them.
//!
//! The window serves them. The stdio bridge forwards prompts/list and prompts/get to the window,
//! stamped with the bridge's own profile so the window answers under it, and serves them from
//! here under that profile only when it cannot connect to one.

use std::cell::RefCell;

use rmcp::ErrorData;
use rmcp::model::{GetPromptResult, JsonObject, Prompt, PromptArgument, PromptMessage, Role};

use crate::server::{PROFILE_ENV, ToolProfile};

struct Arg {
    name: &'static str,
    description: &'static str,
    required: bool,
}

struct Def {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    args: &'static [Arg],
    /// Every tool the script can name, whatever its arguments.
    tools: &'static [&'static str],
    script: fn(&Args) -> Result<String, String>,
}

/// The arguments a client sent. Values may be strings or numbers. Every name a script asks for
/// is noted, so a test can hold the names to the prompt's declared arguments.
struct Args<'a> {
    given: Option<&'a JsonObject>,
    read: RefCell<Vec<String>>,
}

impl<'a> Args<'a> {
    fn new(given: Option<&'a JsonObject>) -> Self {
        Self { given, read: RefCell::new(Vec::new()) }
    }

    fn get(&self, name: &str) -> Option<String> {
        self.read.borrow_mut().push(name.to_string());
        let v = self.given?.get(name)?;
        let s = match v {
            serde_json::Value::String(s) => s.trim().to_string(),
            serde_json::Value::Null => return None,
            other => other.to_string(),
        };
        (!s.is_empty()).then_some(s)
    }

    fn number(&self, name: &str, range: (f64, f64)) -> Result<Option<f64>, String> {
        let Some(s) = self.get(name) else { return Ok(None) };
        match s.parse::<f64>() {
            Ok(x) if x.is_finite() && (range.0..=range.1).contains(&x) => Ok(Some(x)),
            _ => Err(format!("{name} {s:?} is not a number from {} to {}", range.0, range.1)),
        }
    }

    fn one_of(&self, name: &str, choices: &[&'static str]) -> Result<&'static str, String> {
        match self.get(name) {
            None => Ok(choices[0]),
            Some(s) => choices
                .iter()
                .find(|c| c.eq_ignore_ascii_case(&s))
                .copied()
                .ok_or_else(|| format!("{name} {s:?} is not one of {}", choices.join(", "))),
        }
    }

    /// A comma-separated list of panel numbers, 1 to 3.
    fn panels(&self, name: &str) -> Result<Vec<u8>, String> {
        let Some(s) = self.get(name) else { return Ok(vec![1, 2, 3]) };
        let mut out = Vec::new();
        for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match part.parse::<u8>() {
                Ok(p) if (1..=3).contains(&p) && !out.contains(&p) => out.push(p),
                _ => return Err(format!("{name}: {part:?} is not a panel 1, 2 or 3")),
            }
        }
        if out.is_empty() {
            return Err(format!("{name} names no panel"));
        }
        Ok(out)
    }
}

fn list_json(xs: &[u8]) -> String {
    format!("[{}]", xs.iter().map(u8::to_string).collect::<Vec<_>>().join(", "))
}

/// A number as JSON writes it: 2 not 2.0, 0.25 as is.
fn num(x: f64) -> String {
    serde_json::json!(x).to_string().trim_end_matches(".0").to_string()
}

/// A string as a JSON string literal.
fn quoted(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}

const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

fn hum(a: &Args) -> Result<String, String> {
    let target = a.one_of("target", &["patch", "line", "gesture"])?;
    let seconds = a.number("seconds", (0.5, 30.0))?.unwrap_or(6.0);
    let panels = a.panels("panels")?;
    let p = list_json(&panels);
    let step3 = match target {
        "patch" => format!(
            "3. voice_to_patch {{\"wav\": saved_wav, \"panels\": {p}}}. Read the reason given for each field and the warnings. \
             Then apply_semantic_patch {{\"patch_name\": a short name, \"rationale\": one sentence, \"patch\": the patch it \
             returned}} and audition_chord {{\"midi_notes\": [a key from voice.notes]}}."
        ),
        "line" => format!(
            "3. voice_to_trajectory {{\"wav\": saved_wav, \"panel\": {}}}. The line plays on that panel alone only in \
             multi-channel MIDI mode (midi_mode in step 1). Check the keys and the FINE and COARSE lanes it returns, then \
             play_trajectory {{\"trajectory\": the trajectory it returned}}.",
            panels[0]
        ),
        _ => format!(
            "3. voice_to_gesture {{\"wav\": saved_wav, \"panels\": {p}}}. Loudness rides the mixer volume, F1 to F3 the \
             resonators and the centroid the cutoff. Then play_trajectory {{\"trajectory\": the trajectory it returned}}; on \
             fewer than three panels that needs multi-channel MIDI mode."
        ),
    };
    let what = match target {
        "patch" => "a patch",
        "line" => "a line the synth plays back",
        _ => "a one-key gesture",
    };
    let compare = if target == "patch" {
        "\"note\": {\"midi\": that key, \"hold_ms\": the note's length in ms}"
    } else {
        "\"trajectory\": the same trajectory"
    };
    Ok(format!(
        "Turn the person's voice into {what} on the PS-3300, on panels {p}. The mapping is the server's (measured \
         laws); your part is to choose, explain and check.\n\n\
         1. get_synth_status_and_patch. Go on only when connection.state is connected and no other session holds \
         control. Note midi_mode.\n\
         2. capture_voice {{\"seconds\": {seconds}, \"render\": true}}. Ask the person to sing when the window shows SING \
         NOW. A closed-mouth hum gives pitch, vibrato and dynamics but no formants: ask for an open vowel (ah, oh, ee) \
         when the timbre matters. Choose the mic and allow recording in Settings before capturing. Keep \
         saved_wav.\n\
         {step3}\n\
         4. Check it by measurement, not by the recipe: compare_gesture {{\"reference_wav\": saved_wav, \"ref_start_s\": a \
         little before the first note's start_s, \"ref_end_s\": its end (at most 30 s later), {compare}}}. Report pitch \
         RMS, the percent of frames within half a semitone and level RMS. Adjust and compare again at most three times.\n\
         5. Tell the person the ceilings: the synth ignores velocity (loudness is the mixer lane), MG1 is shared per panel, \
         and formants are per panel, so a chord shares one vowel.\n\
         6. If they like it: rate_sound {{\"rating\": their rating 1 to 5, \"tags\": their words}}, and \
         save_preset {{\"name\": a name}} to save the patch."
    ))
}

fn match_reference(a: &Args) -> Result<String, String> {
    let wav = a.get("reference_wav").ok_or("reference_wav is required")?;
    let start = a.number("ref_start_s", (0.0, 36_000.0))?.ok_or("ref_start_s is required")?;
    let end = a.number("ref_end_s", (0.0, 36_000.0))?.ok_or("ref_end_s is required")?;
    if end <= start {
        return Err(format!("ref_end_s {end} is not after ref_start_s {start}"));
    }
    let midi = a.number("midi", (48.0, 96.0))?.ok_or("midi is required")?;
    if midi.fract() != 0.0 {
        return Err(format!("midi {midi} is not a whole key"));
    }
    let kind = a.one_of("kind", &["held", "gesture"])?;
    // compare_gesture's own bounds, so the script never writes a call the tool refuses.
    let max_s = crate::server::MAX_GESTURE_MS as f64 / 1000.0;
    if kind == "gesture" && !(0.05..=max_s).contains(&(end - start)) {
        return Err(format!("ref_start_s {start} to ref_end_s {end}: a gesture span lasts 0.05 to {max_s:.0} s, as compare_gesture takes"));
    }
    let knobs: Vec<String> = a.get("knobs").map(|s| s.split(',').map(str::trim).filter(|k| !k.is_empty()).map(str::to_string).collect()).unwrap_or_default();
    if knobs.len() > 8 {
        return Err(format!("knobs names {} knobs; search_patch takes 1 to 8", knobs.len()));
    }
    let (w, s, e, m) = (quoted(&wav), num(start), num(end), num(midi));
    // search_patch's field for a held note is not named after the tool that scores it.
    let (tool, field, args) = match kind {
        "held" => ("measure", "compare_to_reference", format!("{{\"reference_wav\": {w}, \"notes\": [{{\"midi\": {m}, \"ref_start_s\": {s}, \"ref_end_s\": {e}}}]}}")),
        _ => ("compare_gesture", "compare_gesture", format!("{{\"reference_wav\": {w}, \"ref_start_s\": {s}, \"ref_end_s\": {e}, \"note\": {{\"midi\": {m}}}}}")),
    };
    let check = if kind == "held" {
        "A note read as wrong_note means the reference's strongest partial is not the expected pitch: fix midi or the \
         span, never average it in. A sweep, a pitch step or a note under 0.3 s belongs in compare_gesture."
    } else {
        "It aligns the two onsets and tracks pitch and level every 5 ms on both sides with the same tracker."
    };
    let params = if knobs.is_empty() {
        "\"params\": 1 to 8 continuous knobs the step 3 reading points at, as [{\"field\": \"panel_1.cutoff\"}]".to_string()
    } else {
        format!("\"params\": [{}]", knobs.iter().map(|k| format!("{{\"field\": {}}}", quoted(k))).collect::<Vec<_>>().join(", "))
    };
    Ok(format!(
        "Match the synth to the reference {w}, from {s} s to {e} s, played on key {m}. Judge only by measuring both sides \
         with the same analysis: never by a recipe and never by one averaged spectrum.\n\n\
         1. get_synth_status_and_patch: connected, no other session holding control, and governor takes left.\n\
         2. Baseline: {tool} {args}. {check}\n\
         3. Read where it differs ({}). Make one change at a time with apply_semantic_patch, in physical units where a \
         measured curve exists (cutoff_hz with physical.key set to the note played, reso_1_hz to reso_3_hz, \
         em_attack_ms, em_decay_ms, em_release_ms, mg1_rate_hz, mg2_rate_hz, sg_mod_mg1_cents). Judge a modulation \
         depth on one panel alone with detune at zero.\n\
         4. search_patch {{\"{field}\": {args}, {params}, \"max_takes\": 60}}. It returns a job id: \
         poll get_job {{\"job_id\": that id}} until state is done. The best patch counts only when it beat the seed by \
         more than the noise. The synth is left on it, and the whole search is one undo step (undo_or_redo goes back).\n\
         5. Run step 2 again exactly as before and report the before and after numbers side by side. The sound is not \
         done until this comparison says it is close.\n\
         6. With the person's approval: save_preset {{\"name\": a name}}, and rate_sound \
         with their rating.",
        if kind == "held" {
            "harmonics h2 to h8 marked synth_missing, the octave and fifth below, vibrato and attack"
        } else {
            "pitch RMS, the percent within half a semitone, level RMS and the onsets"
        }
    ))
}

fn patch_bay_session(a: &Args) -> Result<String, String> {
    let goal = a.get("goal").ok_or("goal is required")?;
    let cords = match a.get("cables") {
        None => "Plan the cords from the jacks in ps3300://knowledge/acoustic-guide.".to_string(),
        Some(s) => match serde_json::from_str::<serde_json::Value>(&s) {
            Ok(v @ serde_json::Value::Array(_)) => format!("Use these cords: {v}."),
            _ => return Err("cables is not a JSON array of cords".into()),
        },
    };
    Ok(format!(
        "Plan the patch for {goal}. USB cannot wire or identify analog jacks. A drawing is a plan.\n\n\
         1. Read get_synth_status_and_patch for the drawing, midi_mode and control. Have the player check saved marks \
         against both plugs. For same-panel MG1 pitch or cutoff, offer the built-in modulation controls first.\n\
         2. {cords} Per-panel jacks are objects such as {{\"mg1_out\": 1}} or {{\"ext_freq_control\": 2}}; single jacks are \
         strings such as \"sample_hold_out1\". from must be an output, to an input. Prefer jacks verify_cords can probe: \
         EXT FREQUENCY, EXT CUT OFF, EXT PEAK FREQUENCY, EXT ATTACK and EXT RELEASE on a PSU-3301. EXT PWM, EXT MG1 \
         LEVEL and EXT MG1 FREQ are not probed.\n\
         3. suggest_patch_cables {{\"cables\": the cords, \"instructions\": steps for the person, \"await_human\": true}}. \
         If the client cannot ask, show both endpoints and ask the player here. Recheck the IDs and routes before \
         suggest_patch_cables {{\"confirm_cable_ids\": their ids}}. If the checklist changed, review it again. \
         Never infer a connection from a saved tick.\n\
         4. Check the receiving panel. For external pitch use sg_mod_on with sg_mod_ext. For external cutoff use \
         cutoff_mod_on with cutoff_mod_ext. Use apply_semantic_patch for supported controls only.\n\
         5. The optional verify_cords {{\"cable_ids\": the ids}} (at most 6) changes the sound and plays notes. \
         Check with the player before probing. It can round 10-bit settings. Poll get_job {{\"job_id\": that id}} \
         until the job ends. Read the restoration scope and any stop reason. Every take needs control and counts against the governor. Inspect the current patch afterward. \
         Stop if interrupted or if the starting sound did not return.\n\
         6. Report plugged, unplugged and unclear as estimates of an effect at a supported input. No result \
         identifies the source jack. Check the source is moving if no effect was heard.\n\
         7. When the player is ready, use audition_chord. Use MIDI for the supported modulation controls while the cords stay in."
    ))
}

/// MG1 rates measured on this unit (curves::MG1_RATE at knob 0.6, 0.7, 0.8 and 0.9).
const DEFAULT_RATES_HZ: &str = "32.5, 92.8, 261.5, 687";

fn explore_the_unknown(a: &Args) -> Result<String, String> {
    let panel = a.number("panel", (1.0, 3.0))?.ok_or("panel is required")?;
    if panel.fract() != 0.0 {
        return Err(format!("panel {panel} is not 1, 2 or 3"));
    }
    let panel = panel as usize;
    let rates = match a.get("rates_hz") {
        None => DEFAULT_RATES_HZ.to_string(),
        Some(s) => {
            let mut v = Vec::new();
            for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                match part.parse::<f64>() {
                    Ok(r) if (10.0..=2000.0).contains(&r) => v.push(num(r)),
                    _ => return Err(format!("rates_hz: {part:?} is not a rate from 10 to 2000 Hz")),
                }
            }
            if v.is_empty() {
                return Err("rates_hz names no rate".into());
            }
            v.join(", ")
        }
    };
    let tags = a.get("tags").map(|t| t.split(',').map(str::trim).filter(|x| !x.is_empty()).map(quoted).collect::<Vec<_>>()).unwrap_or_default();
    let tags = if tags.is_empty() { "their words".to_string() } else { format!("[{}]", tags.join(", ")) };
    Ok(format!(
        "Explore audio-rate FM from MG1 on panel {panel} ({}) at {rates} Hz, and save what the person likes.\n\n\
         1. get_synth_status_and_patch: connected, midi_mode multi-channel (explore_modulation plays the panel alone), \
         governor takes left. Ask the person to rest a hand on TOTAL VOLUME; the measured level guard is always on.\n\
         2. For each rate R: explore_modulation {{\"panel\": {panel}, \"rate_hz\": R, \"index\": 1, \"dry_run\": true}} \
         shows the knob step and the rate it stands for, the carriers and the CCs. Then the same call without dry_run. \
         The rate must stay under 0.8 of the lowest key's pitch: leave keys out to let the server pick, or choose keys \
         high enough. start_job {{\"tool\": \"explore_modulation\", \"arguments\": the same}} runs one in the background; \
         get_job reads it.\n\
         3. Read each key's sidebands: their spacing is the rate MG1 really ran at; harmonic means the rate over the \
         carrier sits near a small ratio p/q, inharmonic is the bell and clang region. Try a larger or smaller index at a \
         rate that sounded interesting.\n\
         4. When the person likes a sound: capture_last {{\"save_wav\": \"explore/a short name.wav\", \"seconds\": 10}} \
         keeps it (ps3300://takes lists it, and the take resources read it back), and rate_sound {{\"rating\": their 1 to \
         5, \"tags\": {tags}}} stores it in physical units. The rating is the person's, not yours.\n\
         5. To map the sounds around one they liked: explore_region {{\"params\": [{{\"field\": \"panel_{panel}.mg1_freq\"}}, \
         {{\"field\": \"panel_{panel}.sg_mod_mg1\"}}], \"panel\": {panel}, \"name\": a short region name}}, with \"dry_run\": true \
         first to list the points. It returns a job id: poll get_job until done. Each point is one take on the governor, \
         kept in the atlas with rating 0 and the tags explored and the region's name; the run is one undo step and puts \
         the patch back.\n\
         6. query_atlas {{\"tags\": the tags}} shows what was kept, and {{\"tags\": [the region's name]}} the points around \
         it with what each sounded like; ps3300://memory/taste lists the ratings.\n\
         Each explore_modulation sets sg_mod_on, sg_mod_mg1, mg1_freq and mg1_waveform on the panel as one undo step, \
         and the change stays after the take.",
        PANEL_NAMES[panel - 1]
    ))
}

fn duet_with_me(a: &Args) -> Result<String, String> {
    let style = a.one_of("style", &["answer", "talkbox"])?;
    if style == "talkbox" {
        let d = a.number("duration_s", (1.0, 600.0))?.unwrap_or(120.0);
        let d = num(d);
        return Ok(format!(
            "A talkbox duet: the person plays chords on the PS-3300's own keyboard and sings, and every panel's \
             resonators take the vowel, for {d} s.\n\n\
             1. get_synth_status_and_patch: connected, no other session holding control, and audio_hub with a mic input \
             open (choose it in Settings or start the app with --mic-input).\n\
             2. run_policy {{\"factory\": \"talkbox\", \"duration_s\": {d}, \"dry_run\": true}} returns the policy written \
             out: tell the person what it maps.\n\
             3. run_policy {{\"factory\": \"talkbox\", \"duration_s\": {d}}}. It returns a job id, and the whole length is \
             charged to the governor as sound when it starts. get_job {{\"job_id\": that id}} shows its inputs and CCs \
             live. A chord shares one vowel: formants are per panel.\n\
             4. To change the mapping while it runs: update_policy {{\"job_id\": that id, \"policy\": the new policy}}. \
             cancel_job stops it; so do PANIC, the window taking control, and a trajectory or MIDI file starting.\n\
             5. At the end get_job gives the CCs sent per field and the latency from mic sample to CC, beside the synth's \
             measured 8.2 ms from MIDI to sound."
        ));
    }
    let rounds = a.number("rounds", (1.0, 12.0))?.unwrap_or(4.0);
    let harmony = a.number("harmony", (-24.0, 24.0))?.unwrap_or(-5.0);
    if rounds.fract() != 0.0 || harmony.fract() != 0.0 {
        return Err("rounds and harmony are whole numbers".into());
    }
    let (rounds, harmony) = (num(rounds), num(harmony));
    Ok(format!(
        "A duet in {rounds} rounds: the person sings a phrase and the synth answers with it on LEFT, with a part \
         {harmony} semitones away on CENTER.\n\n\
         1. get_synth_status_and_patch: connected, midi_mode multi-channel (the line and the part play on panels of their \
         own), no other session holding control. Choose the mic and allow recording in Settings first.\n\
         2. To record the duet, record_session {{\"action\": \"start\", \"name\": \"duet\"}} now and {{\"action\": \"stop\"}} \
         at the end.\n\
         3. Each round: capture_voice {{\"seconds\": 6}}, then voice_to_trajectory {{\"wav\": saved_wav, \"panel\": 1, \
         \"harmony\": [{{\"panel\": 2, \"semitones\": {harmony}}}], \"play\": true}}. Wait until \
         get_synth_status_and_patch shows no trajectory running before the next capture_voice, so the synth is not in \
         the person's next take.\n\
         4. Between rounds say what you heard (notes, scoops, vibrato) and change the sound only when the person asks, \
         with apply_semantic_patch (one undo step each).\n\
         5. Ceilings: velocity is ignored, MG1 is shared per panel, and COARSE and FINE move a whole panel, so the part \
         bends with the melody unless voice_to_trajectory gets \"bend_harmony\": false."
    ))
}

static PROMPTS: [Def; 5] = [
    Def {
        name: "hum",
        title: "Hum to patch",
        description: "Record a hum or a sung line and turn it into a patch, a played line or a gesture, then check it \
                      against the take by measurement.",
        args: &[
            Arg { name: "target", description: "patch (default), line or gesture.", required: false },
            Arg { name: "seconds", description: "Seconds to record, 0.5 to 30. Default 6.", required: false },
            Arg { name: "panels", description: "Panels to set, comma-separated, 1 LEFT, 2 CENTER, 3 RIGHT. Default 1,2,3.", required: false },
        ],
        tools: &[
            "get_synth_status_and_patch",
            "capture_voice",
            "voice_to_patch",
            "voice_to_trajectory",
            "voice_to_gesture",
            "apply_semantic_patch",
            "audition_chord",
            "play_trajectory",
            "compare_gesture",
            "rate_sound",
            "save_preset",
        ],
        script: hum,
    },
    Def {
        name: "match_reference",
        title: "Match a reference recording",
        description: "Measure a reference WAV and the synth with the same analysis, adjust, search, and compare again.",
        args: &[
            Arg { name: "reference_wav", description: "Path of the original recording, a WAV file.", required: true },
            Arg { name: "ref_start_s", description: "Start of the note or gesture in the reference, seconds.", required: true },
            Arg { name: "ref_end_s", description: "End of the span, seconds. A gesture's span lasts 0.05 to 30 s.", required: true },
            Arg { name: "midi", description: "Key the synth plays for it, 48 to 96.", required: true },
            Arg { name: "kind", description: "held (default) for a held note, gesture for a sweep, step, blip or swoop.", required: false },
            Arg {
                name: "knobs",
                description: "Knobs to search, comma-separated scope.field, e.g. panel_1.cutoff,panel_1.reso_1. At most 8.",
                required: false,
            },
        ],
        tools: &[
            "get_synth_status_and_patch",
            "measure",
            "compare_gesture",
            "apply_semantic_patch",
            "search_patch",
            "get_job",
            "undo_or_redo",
            "save_preset",
            "rate_sound",
        ],
        script: match_reference,
    },
    Def {
        name: "patch_bay_session",
        title: "Patch-bay session",
        description: "Plan the wiring with the player and offer an optional audio check at supported inputs.",
        args: &[
            Arg { name: "goal", description: "What the cords should do, e.g. \"MG1 of LEFT as vibrato on CENTER\".", required: true },
            Arg {
                name: "cables",
                description: "Optional cords as suggest_patch_cables takes them, a JSON array such as \
                              [{\"from\": {\"mg1_out\": 1}, \"to\": {\"ext_freq_control\": 2}, \"purpose\": \"vibrato\"}].",
                required: false,
            },
        ],
        tools: &["get_synth_status_and_patch", "verify_cords", "suggest_patch_cables", "apply_semantic_patch", "get_job", "audition_chord"],
        script: patch_bay_session,
    },
    Def {
        name: "explore_the_unknown",
        title: "Explore audio-rate FM",
        description: "Sweep MG1 into audio rate on one panel, read the FM sidebands, keep and rate what the person likes, \
                      and map the sounds around it with explore_region.",
        args: &[
            Arg { name: "panel", description: "Panel to explore, 1 LEFT, 2 CENTER or 3 RIGHT.", required: true },
            Arg { name: "rates_hz", description: "MG1 rates to try, comma-separated, 10 to 2000 Hz. Default 32.5, 92.8, 261.5, 687.", required: false },
            Arg { name: "tags", description: "Tags for the ratings, comma-separated.", required: false },
        ],
        tools: &[
            "get_synth_status_and_patch",
            "explore_modulation",
            "start_job",
            "get_job",
            "capture_last",
            "rate_sound",
            "explore_region",
            "query_atlas",
        ],
        script: explore_the_unknown,
    },
    Def {
        name: "duet_with_me",
        title: "Duet with me",
        description: "Sing and the synth answers with your line and a harmony part, or play and sing through the talkbox policy.",
        args: &[
            Arg { name: "style", description: "answer (default): the synth plays each sung phrase back with a part; talkbox: run the talkbox policy.", required: false },
            Arg { name: "rounds", description: "answer: phrases, 1 to 12. Default 4.", required: false },
            Arg { name: "harmony", description: "answer: the part's interval in semitones, -24 to 24. Default -5.", required: false },
            Arg { name: "duration_s", description: "talkbox: seconds, 1 to 600. Default 120.", required: false },
        ],
        tools: &[
            "get_synth_status_and_patch",
            "capture_voice",
            "run_policy",
            "get_job",
            "update_policy",
            "cancel_job",
            "record_session",
            "voice_to_trajectory",
            "apply_semantic_patch",
        ],
        script: duet_with_me,
    },
];

/// The tools of `d` that `profile` hides.
fn hidden(d: &Def, profile: ToolProfile) -> Vec<&'static str> {
    d.tools.iter().copied().filter(|t| !profile.lists(t)).collect()
}

/// Every prompt, for prompts/list under the all profile.
pub fn list() -> Vec<Prompt> {
    list_for(ToolProfile::All)
}

/// The prompts `profile` lists, for prompts/list: each one whose script names only tools the
/// profile lists.
pub fn list_for(profile: ToolProfile) -> Vec<Prompt> {
    PROMPTS
        .iter()
        .filter(|d| hidden(d, profile).is_empty())
        .map(|d| {
            let args = d
                .args
                .iter()
                .map(|a| PromptArgument::new(a.name).with_description(a.description).with_required(a.required))
                .collect();
            Prompt::new(d.name, Some(d.description), Some(args)).with_title(d.title)
        })
        .collect()
}

/// One prompt with its arguments filled in, for prompts/get under the all profile. An unknown
/// name, an unknown or missing argument, or a value out of range is an invalid_params error.
pub fn get(name: &str, arguments: Option<&JsonObject>) -> Result<GetPromptResult, ErrorData> {
    get_for(ToolProfile::All, name, arguments)
}

/// [`get`] under `profile`: a prompt whose script names a tool the profile hides is an
/// invalid_params error naming those tools and the flag that lists them, and a warn line says so.
pub fn get_for(profile: ToolProfile, name: &str, arguments: Option<&JsonObject>) -> Result<GetPromptResult, ErrorData> {
    if let Some(d) = PROMPTS.iter().find(|d| d.name == name) {
        let hidden = hidden(d, profile);
        if !hidden.is_empty() {
            let why = format!(
                "prompt {name} calls {}, which the {} tool profile hides. Start the server with --tools all, or without \
                 {PROFILE_ENV}, to use it",
                hidden.join(", "),
                profile.name()
            );
            tracing::warn!("prompts/get refused: {why}");
            return Err(ErrorData::invalid_params(why, None));
        }
    }
    fill(name, arguments).map(|(r, _)| r)
}

/// [`get`], with the argument names the script asked for.
fn fill(name: &str, arguments: Option<&JsonObject>) -> Result<(GetPromptResult, Vec<String>), ErrorData> {
    let Some(d) = PROMPTS.iter().find(|d| d.name == name) else {
        let names: Vec<&str> = PROMPTS.iter().map(|d| d.name).collect();
        return Err(ErrorData::invalid_params(format!("no prompt {name:?}; the prompts are {}", names.join(", ")), None));
    };
    if let Some(given) = arguments
        && let Some(extra) = given.keys().find(|k| !d.args.iter().any(|a| a.name == k.as_str()))
    {
        return Err(ErrorData::invalid_params(format!("{name} takes no argument {extra:?}"), None));
    }
    let args = Args::new(arguments);
    if let Some(missing) = d.args.iter().find(|a| a.required && args.get(a.name).is_none()) {
        return Err(ErrorData::invalid_params(format!("{name} needs {}: {}", missing.name, missing.description), None));
    }
    args.read.borrow_mut().clear();
    let text = (d.script)(&args).map_err(|e| ErrorData::invalid_params(format!("{name}: {e}"), None))?;
    Ok((GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)]).with_description(d.description), args.read.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn obj(v: Value) -> JsonObject {
        v.as_object().unwrap().clone()
    }

    fn text(r: &GetPromptResult) -> String {
        r.messages.iter().map(|m| m.content.as_text().map(|t| t.text.clone()).unwrap_or_default()).collect()
    }

    /// The arguments each prompt needs, so every prompt can be read.
    fn required(name: &str) -> JsonObject {
        match name {
            "match_reference" => obj(json!({"reference_wav": "/tmp/ref.wav", "ref_start_s": "1.2", "ref_end_s": 3, "midi": "57"})),
            "patch_bay_session" => obj(json!({"goal": "vibrato on CENTER"})),
            "explore_the_unknown" => obj(json!({"panel": "2"})),
            _ => JsonObject::new(),
        }
    }

    #[test]
    fn cord_review_explains_the_limits_before_playing() {
        let name = "patch_bay_session";
        let script = text(&get(name, Some(&required(name))).unwrap());
        for guide in [script.as_str(), crate::knowledge::ACOUSTIC_GUIDE] {
            for phrase in ["USB cannot", "saved marks", "optional", "plays notes", "10-bit", "sg_mod_on", "cutoff_mod_on"] {
                assert!(guide.contains(phrase), "missing patch cord advice: {phrase}");
            }
        }
        assert!(!script.contains("every cord is checked"));
        assert!(!script.contains("the live patch is put back at the end"));
        assert!(script.contains("checklist changed"));
    }

    #[test]
    fn five_prompts_each_listed_with_its_arguments_and_readable() {
        let listed = list();
        let names: Vec<&str> = listed.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["hum", "match_reference", "patch_bay_session", "explore_the_unknown", "duet_with_me"]);
        for p in &listed {
            assert!(p.title.is_some() && p.description.is_some(), "{}", p.name);
            let r = get(&p.name, Some(&required(&p.name))).unwrap();
            assert_eq!(r.messages.len(), 1);
            assert!(text(&r).contains("get_synth_status_and_patch"), "{} starts from the status", p.name);
        }
    }

    /// Each prompt with its required arguments, and every branch a script takes on its optional
    /// ones.
    fn variants() -> Vec<(&'static str, JsonObject)> {
        let mut variants = Vec::new();
        for d in &PROMPTS {
            variants.push((d.name, required(d.name)));
        }
        variants.push(("hum", obj(json!({"target": "line"}))));
        variants.push(("hum", obj(json!({"target": "gesture"}))));
        variants.push(("match_reference", {
            let mut o = required("match_reference");
            o.insert("kind".into(), json!("gesture"));
            o.insert("knobs".into(), json!("panel_1.cutoff, panel_2.reso_1"));
            o
        }));
        variants.push(("patch_bay_session", obj(json!({"goal": "g", "cables": "[]"}))));
        variants.push(("explore_the_unknown", obj(json!({"panel": 1, "rates_hz": "50", "tags": "bell"}))));
        variants.push(("duet_with_me", obj(json!({"style": "talkbox"}))));
        variants
    }

    /// Every argument name a script asks for is declared on its prompt. A misspelled name reads
    /// as missing, so without this its default would be used silently.
    #[test]
    fn every_argument_a_script_reads_is_declared() {
        for (name, args) in variants() {
            let d = PROMPTS.iter().find(|d| d.name == name).unwrap();
            let (_, read) = fill(name, Some(&args)).unwrap();
            assert!(!read.is_empty(), "{name} reads its arguments");
            for r in read {
                assert!(d.args.iter().any(|a| a.name == r), "{name} reads {r:?}, which it does not declare");
            }
        }
    }

    /// Every word of a script that looks like a tool name is one the server routes.
    #[test]
    fn scripts_name_only_real_tools() {
        let tools: Vec<String> = crate::server::Ps3300McpServer::tool_definitions().iter().map(|t| t.name.to_string()).collect();
        let fields = ["sg_mod_ext", "cutoff_mod_ext", "sg_mod_on", "cutoff_mod_on", "sg_mod_mg1", "mg1_freq", "mg1_waveform", "bend_harmony"];
        for (name, args) in variants() {
            let t = text(&get(name, Some(&args)).unwrap());
            for word in t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                let tool_like = word.contains('_') && word.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit());
                let known_other = fields.contains(&word)
                    || word.ends_with("_hz")
                    || word.ends_with("_ms")
                    || word.ends_with("_s")
                    || word.ends_with("_cents")
                    || word.starts_with("reso_")
                    || word.starts_with("panel_")
                    || [
                        "saved_wav", "reference_wav", "midi_notes", "patch_name", "input_device", "midi_mode", "job_id", "cable_ids",
                        "confirm_cable_ids", "await_human", "dry_run", "max_takes", "rate_hz", "save_wav", "wrong_note", "synth_missing",
                        "compare_to_reference", "audio_hub", "sample_hold_out1", "mg1_out", "ext_freq_control", "acoustic_guide", "rates_hz", "hold_ms",
                    ]
                    .contains(&word);
                assert!(!tool_like || known_other || tools.iter().any(|t| t == word), "{name}: {word:?} is not a tool");
            }
        }
    }

    /// The tools each script names, over every branch its arguments take: each word that is a
    /// tool's name.
    fn named_tools(name: &str) -> Vec<String> {
        let tools: Vec<String> = crate::server::Ps3300McpServer::tool_definitions().iter().map(|t| t.name.to_string()).collect();
        let mut named: Vec<String> = Vec::new();
        for (_, args) in variants().into_iter().filter(|(n, _)| *n == name) {
            let t = text(&get(name, Some(&args)).unwrap());
            for word in t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                if tools.iter().any(|x| x == word) && !named.iter().any(|x| x == word) {
                    named.push(word.to_string());
                }
            }
        }
        named.sort();
        named
    }

    /// Each prompt's `tools` are the tools its script names, no more and no fewer, so the profile
    /// filter reads what a client would be told to call. Seen failing with verify_cords left off
    /// patch_bay_session's list.
    #[test]
    fn each_prompt_declares_every_tool_its_script_names() {
        for d in &PROMPTS {
            let mut declared: Vec<String> = d.tools.iter().map(|t| t.to_string()).collect();
            declared.sort();
            assert_eq!(declared, named_tools(d.name), "{}", d.name);
        }
    }

    /// A profile lists a prompt only when it lists every tool the prompt's script names, read from
    /// the scripts themselves: the all profile all five, the core profile the ones whose every
    /// tool is in CORE_TOOLS (none of the five today). Under core, prompts/get refuses each
    /// prompt it does not list, naming each tool core hides and the flag. Seen failing with the
    /// profile ignored (`hidden` always empty): core listed all five.
    #[test]
    fn a_profile_lists_a_prompt_only_when_it_lists_every_tool_its_script_names() {
        for profile in [ToolProfile::All, ToolProfile::Core] {
            let listed: Vec<String> = list_for(profile).iter().map(|p| p.name.to_string()).collect();
            let want: Vec<String> =
                PROMPTS.iter().filter(|d| named_tools(d.name).iter().all(|t| profile.lists(t))).map(|d| d.name.to_string()).collect();
            assert_eq!(listed, want, "{}", profile.name());
            for d in &PROMPTS {
                let got = get_for(profile, d.name, Some(&required(d.name)));
                if want.iter().any(|w| w == d.name) {
                    assert!(got.is_ok(), "{} under {}: {:?}", d.name, profile.name(), got.err());
                    continue;
                }
                let e = got.expect_err(d.name).message;
                let hides = named_tools(d.name).into_iter().filter(|t| !profile.lists(t)).collect::<Vec<_>>();
                assert!(hides.iter().all(|t| e.contains(t.as_str())) && e.contains("--tools all"), "{}: {e}", d.name);
            }
        }
        assert_eq!(list_for(ToolProfile::All).len(), PROMPTS.len());
        assert_eq!(list().len(), PROMPTS.len(), "list is the all profile's");
        assert!(get("hum", None).is_ok(), "get is the all profile's");
    }

    /// Every knob a script writes as {"field": "scope.field"} is one search_patch and explore_region
    /// take, read through the same `search::Param::parse` they call.
    #[test]
    fn every_knob_a_script_writes_is_one_the_tools_take() {
        let mut seen = 0;
        for (name, args) in variants() {
            let t = text(&get(name, Some(&args)).unwrap());
            for field in t.split("{\"field\": \"").skip(1).filter_map(|s| s.split('"').next()) {
                assert!(crate::search::Param::parse(field, None).is_ok(), "{name}: {field:?} is not a knob search_patch or explore_region takes");
                seen += 1;
            }
        }
        assert!(seen >= 4, "the scripts write knobs: {seen}");
        let t = text(&get("explore_the_unknown", Some(&obj(json!({"panel": 2})))).unwrap());
        assert!(t.contains("explore_region {\"params\": [{\"field\": \"panel_2.mg1_freq\"}, {\"field\": \"panel_2.sg_mod_mg1\"}], \"panel\": 2"), "{t}");
    }

    /// Every call match_reference writes out, to the tool that scores the note and to search_patch,
    /// reads as that tool's own input, for a held note and for a gesture.
    #[test]
    fn the_calls_match_reference_writes_are_ones_the_tools_take() {
        use crate::{search_tools::SearchPatchParams, server::CompareGestureParams, server::MeasureParams};
        // The object after `name ` in the script.
        let call = |t: &str, name: &str| -> Value {
            let from = t.split(&format!("{name} {{")).nth(1).unwrap_or_else(|| panic!("no call to {name}: {t}"));
            serde_json::Deserializer::from_str(&format!("{{{from}")).into_iter().next().unwrap().unwrap_or_else(|e| panic!("{name}: {e}: {t}"))
        };
        for kind in ["held", "gesture"] {
            let mut args = required("match_reference");
            args.insert("kind".into(), json!(kind));
            args.insert("knobs".into(), json!("panel_1.cutoff"));
            let t = text(&get("match_reference", Some(&args)).unwrap());
            let search = serde_json::from_value::<SearchPatchParams>(call(&t, "search_patch")).unwrap_or_else(|e| panic!("{kind}: search_patch refuses it: {e}"));
            assert_eq!((search.compare_to_reference.is_some(), search.compare_gesture.is_some()), (kind == "held", kind == "gesture"));
            let scored = match kind {
                "held" => serde_json::from_value::<MeasureParams>(call(&t, "measure")).map(|_| ()),
                _ => serde_json::from_value::<CompareGestureParams>(call(&t, "compare_gesture")).map(|_| ()),
            };
            scored.unwrap_or_else(|e| panic!("{kind}: step 2's call is refused: {e}"));
        }
    }

    #[test]
    fn arguments_fill_the_script() {
        let mut args = required("match_reference");
        args.insert("knobs".into(), json!("panel_1.cutoff,panel_1.reso_1"));
        let t = text(&get("match_reference", Some(&args)).unwrap());
        assert!(t.contains("measure {\"reference_wav\": \"/tmp/ref.wav\", \"notes\": [{\"midi\": 57, \"ref_start_s\": 1.2, \"ref_end_s\": 3}]}"), "{t}");
        assert!(t.contains("\"params\": [{\"field\": \"panel_1.cutoff\"}, {\"field\": \"panel_1.reso_1\"}]"), "{t}");
        let t = text(&get("hum", Some(&obj(json!({"target": "line", "panels": "2,3", "seconds": 4})))).unwrap());
        assert!(t.contains("capture_voice {\"seconds\": 4,") && t.contains("voice_to_trajectory {\"wav\": saved_wav, \"panel\": 2}"), "{t}");
        let t = text(&get("duet_with_me", Some(&obj(json!({"harmony": "7", "rounds": 2})))).unwrap());
        assert!(t.contains("\"semitones\": 7") && t.contains("2 rounds"), "{t}");
        let t = text(&get("explore_the_unknown", Some(&obj(json!({"panel": 3, "tags": "bell, glass"})))).unwrap());
        assert!(t.contains("panel 3 (RIGHT)") && t.contains("[\"bell\", \"glass\"]") && t.contains(DEFAULT_RATES_HZ), "{t}");
    }

    #[test]
    fn bad_arguments_are_refused_by_name() {
        let refused = |name: &str, args: Value, needle: &str| {
            let e = get(name, Some(&obj(args))).unwrap_err();
            assert!(e.message.contains(needle), "{name}: {}", e.message);
        };
        assert!(get("nope", None).unwrap_err().message.contains("hum, match_reference"));
        refused("match_reference", json!({"reference_wav": "r.wav", "ref_start_s": 1, "ref_end_s": 2}), "needs midi");
        refused("match_reference", json!({"reference_wav": "r.wav", "ref_start_s": 2, "ref_end_s": 1, "midi": 60}), "not after");
        refused("match_reference", json!({"reference_wav": "r.wav", "ref_start_s": 1, "ref_end_s": 2, "midi": 30}), "48 to 96");
        refused("match_reference", json!({"reference_wav": "r.wav", "ref_start_s": 1, "ref_end_s": 2, "midi": 60, "kind": "sweep"}), "held, gesture");
        let gesture = |start: f64, end: f64| json!({"reference_wav": "r.wav", "ref_start_s": start, "ref_end_s": end, "midi": 60, "kind": "gesture"});
        refused("match_reference", gesture(1.0, 41.0), "lasts 0.05 to 30 s");
        refused("match_reference", gesture(1.0, 1.01), "lasts 0.05 to 30 s");
        assert!(get("match_reference", Some(&obj(gesture(1.0, 31.0)))).is_ok(), "a 30 s gesture is what compare_gesture takes");
        refused("hum", json!({"panels": "1,4"}), "not a panel");
        refused("hum", json!({"voice": "x"}), "no argument \"voice\"");
        refused("patch_bay_session", json!({"goal": "g", "cables": "{\"from\": 1}"}), "JSON array");
        refused("explore_the_unknown", json!({"panel": 2, "rates_hz": "5000"}), "10 to 2000");
        refused("duet_with_me", json!({"style": "talkbox", "duration_s": 900}), "1 to 600");
        assert!(get("explore_the_unknown", None).unwrap_err().message.contains("needs panel"));
    }

    #[test]
    fn no_dashes_in_any_prompt() {
        for d in &PROMPTS {
            let t = text(&get(d.name, Some(&required(d.name))).unwrap()) + d.description;
            assert!(!t.contains('\u{2014}') && !t.contains('\u{2013}'), "{}", d.name);
        }
    }
}
