//! learn_character: recordings on disk made into a character a policy can perform, on its own
//! router (`character_router`), joined to the main one in `server.rs`.
//!
//! Each file is read every 10 ms as pitch, level, brightness and buzz and cut into syllables
//! (`ps3300_audio::syllables`); the syllables of all the files are classed and their order
//! counted (`ps3300_core::learned::learn`); the character is kept as `characters/<name>.json`
//! in the app's data folder (`ps3300_core::learned::Store`). A policy then names it:
//! `"character": {"name": "<name>", "panel": 1}`. run_policy, update_policy and replay_voice read
//! the file when they build the policy (`Ps3300McpServer::characters`), and a run holds what it
//! read, so a character learned again under the same name changes the next run, not one playing.
//! Stage's Chirp performs the one the stage_character setting names (`cast_for_chirp`): the
//! factory chirp of run_policy and replay_voice, and the window's, whose CHARACTER picker sets it.
//!
//! With `fit` in place of `files` the call scores recordings against a character and learns
//! nothing (`score`). The files are named, found and read as `files` are, their syllables are cut
//! and classed by the function the learner counts from and kept in the unbroken sounds they were
//! cut from (`learned::sounds`), and their order is read under the order of the character `name`,
//! built-in or kept (`learned::fit`): each file alone, so a file reads the same whatever else is
//! in the call, and all of them together. The order is read against two baselines, each of
//! `learned::FIT_SHUFFLES` shuffles on `learned::FIT_SEED`: the same syllables shuffled one by
//! one, and the same sounds shuffled whole. The second is there because the pieces of one sound
//! keep their order whoever made the sound, so the first alone reads random gestures as the
//! character's order. What both showed on a learned character's recordings and on takes of the
//! synth, and what they cannot show, is in reference/measured-response.md ("How well a recording
//! keeps a character's order").
//!
//! It reads files and, when it learns, writes one file. It plays nothing and changes nothing on
//! the synth, so it does not pass `admit` and needs no control. The files are read only through
//! the approved input roots and then the voice corpus (`SaveJail::resolve_existing`),
//! each through `server::reference_wav` and its size cap.
//!
//! The work runs inside the call, on a blocking thread. A caller that goes away mid-call does not
//! stop it: the file is still written, whole or not at all (`save_jail::write_replacing` renames
//! a finished file into place, so a policy built at that moment reads the old character or the
//! new one, never part of one). Two calls with one name each write a whole file; the later
//! rename stays. A fit left by its caller ends when its last file is scored, or at the first file
//! or name it refuses, and leaves nothing: it holds no control, sounds nothing and writes no
//! file, so the bridge switch, a shutdown, the window taking control and a trajectory starting
//! have nothing of its to end, and a panic inside it comes back as a refusal. Its work is bounded
//! by what it may read: at most `MAX_FILES` files under the size cap, read as `files` are, and
//! their syllables summed `learned::FIT_SHUFFLES` times for each baseline, for each file and
//! again for all of them. Reading is nearly all of it: nine 12.5 s takes at 192 kHz took 4.05 s
//! to read and 0.12 s to score, each alone and all together against both baselines, in a scratch
//! build of the two crates at opt-level 1, and the whole call took 128 s in the unoptimized test
//! build (20 clips at 44.1 kHz, 42 s of audio, took 5.9 s there). The cost of 64 files at the
//! size cap was not measured; it is the reading `files` already does.
//!
//! Every refusal is logged with `tracing::warn!` and says that nothing was saved.

use std::path::{Path, PathBuf};

use ps3300_core::learned::{self, Reading, Store};
use ps3300_core::save_jail::SaveJail;
use ps3300_core::settings::Singing;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::{Ps3300McpServer, fail, ok};

/// The most files one call reads.
pub const MAX_FILES: usize = 64;
/// The longest description kept, characters.
pub const MAX_DESCRIPTION: usize = 400;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LearnCharacterParams {
    /// With files, give a name of 1 to 24 characters using a to z, 0 to 9, - and _. An existing learned
    /// character of that name is replaced. Built-in names are reserved. With fit, give chirp, Bright, Low,
    /// Bramble or a learned name. Built-ins also accept other capitalizations. An exact learned name takes
    /// precedence. Omit for list.
    #[serde(default)]
    pub name: Option<String>,
    /// The recordings to learn from, 1 to 64 WAV files, at least 20 syllables between them (a few seconds of a
    /// lively voice). Each is a path relative to recordings/ (as ps3300://takes lists them, .wav optional), a voice
    /// corpus name such as sing1b, or an absolute .wav path under recordings/, corpus/voice or the approved input
    /// folder. Saved microphone takes need read permission. All channels are averaged. Needed unless list is true or fit is given.
    #[serde(default)]
    pub files: Option<Vec<String>>,
    /// What the character is, in a sentence, at most 400 characters; kept in its file and shown by list. Left out,
    /// it says how many recordings and seconds it was learned from.
    #[serde(default)]
    pub description: Option<String>,
    /// true lists every character a policy can name, built-in and learned, each with its description and counts,
    /// and learns nothing. Give it alone.
    #[serde(default)]
    pub list: Option<bool>,
    /// Recordings to score against the character name, 1 to 64 WAV files named as files names them. Nothing is
    /// learned or saved. Each file, and all of them together under overall, comes back with seconds, syllables,
    /// sounds (the unbroken sounds the syllables were cut from), phrases, bits_per_syllable (the bits the order of
    /// its syllable classes needs under the character's order; lower is likelier), and two baselines of 1000 seeded
    /// shuffles each, made inside each recording. shuffled_mean, shuffled_sd, gap_bits (the mean less
    /// bits_per_syllable), gap_sd (that gap in standard deviations; null when every order reads the same) and
    /// shuffles_at_or_under (how many shuffles needed as few bits) are for its syllables shuffled one by one with
    /// the phrase lengths kept. sound_shuffled_mean, sound_shuffled_sd, sound_gap_bits, sound_gap_sd and
    /// sound_shuffles_at_or_under are the same for its whole sounds shuffled, the syllables inside each left in
    /// order. A sweep cut into syllables brings an order of its own, so gap_sd alone does not show that a
    /// performance drew from the character: judge that by sound_gap_sd, the order between the sounds, which took
    /// about 30 s of performance to show on paper. Then known_share (the share of syllables of a class the
    /// character holds) and reading, which says both in plain sentences: 3 standard deviations or more read as the
    /// character's order, 2 to 3 as a weak sign, under 2 as none. It reads the order of the syllables as cut,
    /// whoever made it, and nothing of the sound, and a character's own source recordings read lower than new ones
    /// would. Refused with files, description or list.
    #[serde(default)]
    pub fit: Option<Vec<String>>,
}

/// The WAV `file` names: under the recordings jail first, then in the voice corpus as
/// replay_voice reads it. A name with no extension is taken as a .wav.
pub(crate) fn source_file(recordings: &SaveJail, file: &str) -> Result<PathBuf, String> {
    let f = file.trim();
    let name = if Path::new(f).extension().is_none() { format!("{f}.wav") } else { f.to_string() };
    let corpus = SaveJail::new("learn_character file", crate::policy_tools::corpus_dir(), vec![]).require_extension("wav");
    match recordings.resolve_existing(&name) {
        Ok(path) => Ok(path),
        Err(first) => corpus.resolve_existing(&name).map_err(|_| {
            if corpus.default_root().is_none() {
                return format!("{first}. The voice corpus (corpus/voice) is unavailable");
            }
            format!("{first}. It is not in the voice corpus (corpus/voice) either")
        }),
    }
}

/// One file read: its length, its syllables, and what the learner takes.
struct Source {
    path: PathBuf,
    seconds: f64,
    reading: Reading,
}

/// Read the WAV at `path` as frames and syllables. Blocking.
fn read_source(path: &Path) -> Result<Source, String> {
    let (x, sr) = ps3300_audio::wav::read_mono(&crate::server::reference_wav(path)?, None)?;
    let t = ps3300_audio::syllables::track(&x, sr).map_err(|e| format!("{}: {e}", path.display()))?;
    let spans = ps3300_audio::syllables::syllables(&t);
    Ok(Source {
        path: path.to_path_buf(),
        seconds: x.len() as f64 / f64::from(sr),
        reading: Reading { st: t.st, db: t.db, bright: t.bright, buzz: t.buzz, spans },
    })
}

/// Read `paths`, learn `name` from them and keep it in `store`. Blocking.
fn learn_and_keep(store: &Store, name: &str, description: Option<&str>, paths: &[PathBuf]) -> Result<Value, String> {
    let sources = paths.iter().map(|p| read_source(p)).collect::<Result<Vec<_>, _>>()?;
    let seconds: f64 = sources.iter().map(|s| s.seconds).sum();
    let said = match description {
        Some(d) => d.to_string(),
        None => format!("Learned from {} recordings: {seconds:.0} s read every 10 ms as pitch, level, brightness and buzz.", sources.len()),
    };
    let readings: Vec<Reading> = sources.iter().map(|s| s.reading.clone()).collect();
    let learned = learned::learn(name, &said, &readings)?;
    let replaced = store.names().iter().any(|n| n == name);
    let saved = store.save(&learned.character)?;
    let c = &learned.character;
    let sounding: usize = c.syllables.iter().map(|s| s.st.len()).sum();
    Ok(json!({
        "name": c.name,
        "description": c.description,
        "saved": saved.display().to_string(),
        "replaced": replaced,
        "seconds_read": (seconds * 100.0).round() / 100.0,
        "seconds_sounding": sounding as f64 / 100.0,
        "syllables": c.syllables.len(),
        "phrases": learned.phrases,
        "classes": c.classes.len(),
        "contexts": c.next.len(),
        "range_st": c.range_st,
        "files": sources.iter().map(|s| json!({
            "path": s.path.display().to_string(),
            "seconds": (s.seconds * 100.0).round() / 100.0,
            "syllables": s.reading.spans.len(),
        })).collect::<Vec<_>>(),
        "characters": learned::names(Some(store)),
        "run_with": {"character": {"name": c.name, "panel": 1}},
        "chirp_plays_it_with": {"set_settings": {"stage_character": c.name}},
    }))
}

/// What a fit reads, sent with every result so a gap is not taken for more than it is.
const FIT_READS: &str = "The order of the syllables as cut from the recordings, whoever or whatever made it, and nothing of the sound. \
    gap_sd is against the same syllables shuffled one by one. The pieces one unbroken sound is cut into follow one another however the \
    sound came about, so that gap alone does not show that a performance drew from the character: random gestures on the synth read 4.3. \
    sound_gap_sd is against the same sounds shuffled whole, which only an order between the sounds can beat; it needs about 30 s of \
    performance, or several takes scored together, to read. A character's own source recordings read lower than new ones would.";

/// `x` to the nearest 1 in `per`, with no minus sign on a zero.
fn rounded(x: f64, per: f64) -> f64 {
    let r = (x * per).round() / per;
    if r == 0.0 { 0.0 } else { r }
}

/// A fit as the tool gives it, for the character `name`: bits and shares to 4 decimals, a gap in
/// standard deviations to 2. `None` is a recording with no syllable in it.
fn fit_json(fit: Option<&learned::Fit>, name: &str) -> Value {
    match fit {
        Some(f) => json!({
            "syllables": f.syllables,
            "sounds": f.sounds,
            "phrases": f.phrases,
            "bits_per_syllable": rounded(f.bits, 1e4),
            "shuffled_mean": rounded(f.shuffled.mean, 1e4),
            "shuffled_sd": rounded(f.shuffled.sd, 1e4),
            "gap_bits": rounded(f.gap_bits(), 1e4),
            "gap_sd": f.gap_sd().map(|sd| rounded(sd, 1e2)),
            "shuffles_at_or_under": f.shuffled.at_or_under,
            "sound_shuffled_mean": rounded(f.sound_shuffled.mean, 1e4),
            "sound_shuffled_sd": rounded(f.sound_shuffled.sd, 1e4),
            "sound_gap_bits": rounded(f.sound_gap_bits(), 1e4),
            "sound_gap_sd": f.sound_gap_sd().map(|sd| rounded(sd, 1e2)),
            "sound_shuffles_at_or_under": f.sound_shuffled.at_or_under,
            "known_share": rounded(f.known_share(), 1e4),
            "reading": f.reading(name),
        }),
        None => json!({
            "syllables": 0,
            "sounds": 0,
            "phrases": 0,
            "bits_per_syllable": null,
            "shuffled_mean": null,
            "shuffled_sd": null,
            "gap_bits": null,
            "gap_sd": null,
            "shuffles_at_or_under": null,
            "sound_shuffled_mean": null,
            "sound_shuffled_sd": null,
            "sound_gap_bits": null,
            "sound_gap_sd": null,
            "sound_shuffles_at_or_under": null,
            "known_share": null,
            "reading": "No syllable was read in it.",
        }),
    }
}

/// Read `files` through `jail` and score them against the character `name`, built-in or kept in
/// `store`. Blocking, and it writes nothing. Each file is scored alone on `learned::FIT_SEED`, so
/// it reads the same in any batch, and then all of them together.
fn score(store: Option<&Store>, jail: &SaveJail, name: &str, files: &[String]) -> Result<Value, String> {
    let held = learned::find(name, store)?;
    let name = held.character.name.as_str();
    let paths = files.iter().map(|f| source_file(jail, f)).collect::<Result<Vec<_>, _>>()?;
    let sources = paths.iter().map(|p| read_source(p)).collect::<Result<Vec<_>, _>>()?;
    let read: Vec<learned::Sounds> =
        sources.iter().map(|s| learned::sounds(&s.reading).map_err(|e| format!("{}: {e}", s.path.display()))).collect::<Result<_, _>>()?;
    let seconds: f64 = sources.iter().map(|s| s.seconds).sum();
    let Some(overall) = learned::fit(&held, &read, learned::FIT_SHUFFLES, learned::FIT_SEED) else {
        return Err(format!("no syllable was read in {} recordings ({seconds:.1} s), so there is no order to score", sources.len()));
    };
    let rows: Vec<Value> = sources
        .iter()
        .zip(&read)
        .map(|(s, sounds)| {
            let alone = learned::fit(&held, std::slice::from_ref(sounds), learned::FIT_SHUFFLES, learned::FIT_SEED);
            let mut row = fit_json(alone.as_ref(), name);
            row["path"] = json!(s.path.display().to_string());
            row["seconds"] = json!(rounded(s.seconds, 1e2));
            row
        })
        .collect();
    let mut all = fit_json(Some(&overall), name);
    all["files"] = json!(sources.len());
    all["seconds"] = json!(rounded(seconds, 1e2));
    Ok(json!({
        "character": name,
        "built_in": matches!(held, learned::Held::BuiltIn(_)),
        "shuffles": learned::FIT_SHUFFLES,
        "overall": all,
        "files": rows,
        "reads": FIT_READS,
    }))
}

/// `singing` as Stage's Chirp plays it: its character as saved while that one is still there,
/// else the built-in chirp, with why (`learned::or_chirp`). The saved setting is not changed.
/// The caller logs the reason and shows it. Blocking: it reads the character's file.
pub fn cast_for_chirp(mut singing: Singing, store: Option<&Store>) -> (Singing, Option<String>) {
    let (plays, why) = learned::or_chirp(singing.character.trim(), store);
    singing.character = plays;
    (singing, why)
}

impl Ps3300McpServer {
    /// Where learned characters are kept, for the window's CHARACTER picker and its Chirp mode.
    pub fn characters(&self) -> Option<&Store> {
        self.characters.as_ref()
    }

    /// Where saved sentences are kept, for the window's list of them.
    pub fn phrases(&self) -> Option<&ps3300_core::phrase::Store> {
        self.phrases.as_ref()
    }

    /// The files a policy may name.
    pub(crate) fn policy_files(&self) -> ps3300_core::policy::Files<'_> {
        ps3300_core::policy::Files { characters: self.characters.as_ref(), phrases: self.phrases.as_ref(), expressions: self.expressions.as_ref(), carried: None }
    }

    /// learn_character with `fit`: the recordings `fit` names are scored against the character
    /// `name`, and nothing is learned or saved. `with_files` and `with_description` say whether
    /// the call also gave what only learning takes, which is refused.
    async fn score_recordings(&self, name: Option<String>, with_files: bool, with_description: bool, fit: Vec<String>) -> Result<CallToolResult, ErrorData> {
        let nothing = |e: String| format!("{e}. Nothing was scored or saved.");
        if with_files {
            return refuse(nothing("fit and files: give one of them; files learns a character from recordings, fit scores recordings against the character name".into()));
        }
        if with_description {
            return refuse(nothing("description: it goes with files; fit learns no character to describe".into()));
        }
        let name = name.unwrap_or_default().trim().to_string();
        if name.is_empty() {
            return refuse(nothing("name: fit needs the character to score against; list true names them".into()));
        }
        if fit.is_empty() || fit.len() > MAX_FILES {
            return refuse(nothing(format!("fit: {} given; give 1 to {MAX_FILES} WAV files", fit.len())));
        }
        let store = self.characters.clone();
        let jail = self.recording_input_jail("learn_character file");
        match tokio::task::spawn_blocking(move || score(store.as_ref(), &jail, &name, &fit)).await {
            Ok(Ok(v)) => {
                let all = &v["overall"];
                tracing::info!(
                    character = v["character"].as_str(),
                    files = all["files"].as_u64(),
                    syllables = all["syllables"].as_u64(),
                    sounds = all["sounds"].as_u64(),
                    bits_per_syllable = all["bits_per_syllable"].as_f64(),
                    gap_sd = all["gap_sd"].as_f64(),
                    sound_gap_sd = all["sound_gap_sd"].as_f64(),
                    "learn_character scored recordings against a character and saved nothing"
                );
                ok(v)
            }
            Ok(Err(e)) => refuse(nothing(e)),
            Err(e) => refuse(nothing(format!("the scoring task failed: {e}"))),
        }
    }
}

/// Every character a policy can name, built-in ones first. A kept file that does not load is
/// listed with what is wrong in it. Blocking: it reads each kept file.
fn list(store: Option<&Store>) -> Value {
    let rows: Vec<Value> = learned::names(store)
        .into_iter()
        .map(|name| match learned::find(&name, store) {
            Ok(held) => {
                let c = &held.character;
                json!({
                    "name": name,
                    "built_in": matches!(held, learned::Held::BuiltIn(_)),
                    "description": c.description,
                    "syllables": c.syllables.len(),
                    "classes": c.classes.len(),
                    "contexts": c.next.len(),
                    "range_st": held.range_st(),
                })
            }
            Err(e) => json!({"name": name, "built_in": false, "error": e}),
        })
        .collect();
    json!({"characters": rows, "folder": store.map(|s| s.dir().display().to_string())})
}

/// A refusal: logged, and returned as the tool's error.
fn refuse(why: String) -> Result<CallToolResult, ErrorData> {
    tracing::warn!("learn_character refused: {why}");
    fail(why)
}

#[tool_router(router = character_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    #[tool(
        description = "Learn a character for a policy to perform on held keys. Give WAV files in recordings/, the approved input folder or the \
            voice corpus. Saves syllables and their order in characters/<name>.json. Use \"character\": {\"name\": name, \
            \"panel\": 1} in a policy. With fit, score the order in recordings against a character in bits per syllable, \
            comparing shuffled syllables and shuffled sounds. Saves nothing with fit. With list true, see chirp, \
            Bright, Low, Bramble and all learned characters. Plays nothing and needs no control.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    async fn learn_character(&self, params: Parameters<LearnCharacterParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("learn_character");
        let p = params.0;
        let store = self.characters.clone();
        if p.list.unwrap_or(false) {
            if p.name.is_some() || p.files.is_some() || p.description.is_some() || p.fit.is_some() {
                return refuse("list: give it alone; with name, files or fit nothing is listed. Nothing was read or saved.".into());
            }
            return match tokio::task::spawn_blocking(move || list(store.as_ref())).await {
                Ok(v) => ok(v),
                Err(e) => refuse(format!("the list task failed: {e}")),
            };
        }
        if let Some(fit) = p.fit {
            return self.score_recordings(p.name, p.files.is_some(), p.description.is_some(), fit).await;
        }
        let nothing = |e: String| format!("{e}. Nothing was saved.");
        let Some(store) = store else {
            return refuse(nothing("this system names no data folder to keep a character in".into()));
        };
        let name = p.name.unwrap_or_default().trim().to_string();
        if let Err(e) = learned::check_name(&name) {
            return refuse(nothing(e));
        }
        let files = p.files.unwrap_or_default();
        if files.is_empty() || files.len() > MAX_FILES {
            return refuse(nothing(format!("files: {} given; give 1 to {MAX_FILES} WAV files", files.len())));
        }
        let description = p.description.map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
        if let Some(d) = &description
            && d.chars().count() > MAX_DESCRIPTION
        {
            return refuse(nothing(format!("description: {} characters, at most {MAX_DESCRIPTION}", d.chars().count())));
        }
        let jail = self.recording_input_jail("learn_character file");
        let mut paths = Vec::with_capacity(files.len());
        for f in &files {
            match source_file(&jail, f) {
                Ok(path) => paths.push(path),
                Err(e) => return refuse(nothing(e)),
            }
        }
        match tokio::task::spawn_blocking(move || learn_and_keep(&store, &name, description.as_deref(), &paths)).await {
            Ok(Ok(v)) => {
                tracing::info!(name = v["name"].as_str(), syllables = v["syllables"].as_u64(), saved = v["saved"].as_str(), "learn_character kept a character");
                ok(v)
            }
            Ok(Err(e)) => refuse(nothing(e)),
            Err(e) => refuse(nothing(format!("the learning task failed: {e}"))),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ps3300_core::character::{Loaded, Performer};
    use ps3300_core::policy::Policy;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig};

    const SR: u32 = 48_000;

    /// A fresh folder for one test, by its tag, with recordings/ in it.
    fn fresh(tag: &str) -> PathBuf {
        let dir = ps3300_core::test_dir::fresh(&format!("characters-{tag}"));
        std::fs::create_dir_all(dir.join("recordings")).unwrap();
        dir
    }

    fn server_on(dir: &Path) -> Ps3300McpServer {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        Ps3300McpServer::new(Some(dir), engine, PresetLibrary::new(dir.join("presets")))
            .with_capture_jail(SaveJail::new("capture_last", Some(dir.join("recordings")), vec![]).require_extension("wav"))
    }

    fn args(v: Value) -> Parameters<LearnCharacterParams> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    fn text(r: &CallToolResult) -> String {
        r.content[0].as_text().unwrap().text.clone()
    }

    fn json_of(r: &CallToolResult) -> Value {
        assert_ne!(r.is_error, Some(true), "{}", text(r));
        serde_json::from_str(&text(r)).unwrap()
    }

    /// The lowest and highest pitch `chirps` is built from, Hz.
    const SPAN_HZ: [f64; 2] = [700.0, 1800.0];

    /// `count` chirps, glides and held tones between 700 Hz and 1.8 kHz with rests between them,
    /// a longer rest after every fourth, written as a WAV at `path`.
    pub(crate) fn chirps(path: &Path, count: usize) {
        chirps_of(path, &(0..count).collect::<Vec<_>>());
    }

    /// One sound for each of `kinds`, in that order, written as a WAV at `path`. A kind is a
    /// number: it picks the sound's pitch by its remainder on 3, its length by its remainder on 4
    /// and its shape (held, a glide up or down the whole span, a glide from its pitch up or down)
    /// by its remainder on 5, so the kinds 0, 1, 2 and on are a cycle of 60 sounds. A rest follows
    /// each sound, a longer one after every fourth in the file.
    fn chirps_of(path: &Path, kinds: &[usize]) {
        let mut parts = vec![(0.0, 0.0, 0.05)];
        for (at, &i) in kinds.iter().enumerate() {
            let (lo, hi) = (SPAN_HZ[0], SPAN_HZ[1]);
            let mid = [900.0, 1200.0, 1500.0][i % 3];
            let seconds = [0.06, 0.10, 0.18, 0.30][i % 4];
            parts.push(match i % 5 {
                0 => (mid, mid, seconds),
                1 => (lo, hi, seconds),
                2 => (hi, lo, seconds),
                3 => (mid, hi, seconds),
                _ => (mid, lo, seconds),
            });
            parts.push((0.0, 0.0, if at % 4 == 3 { 0.45 } else { 0.08 }));
        }
        let x = ps3300_audio::syllables::line(&parts, &[(1.0, 1.0), (2.0, 0.3)], SR);
        ps3300_audio::wav::write_mono(path, &x, SR).unwrap();
    }

    /// `v` in another order, the same on every run: Fisher-Yates on a generator of the test's own.
    fn scrambled(mut v: Vec<usize>, seed: u64) -> Vec<usize> {
        let mut s = seed;
        for i in (1..v.len()).rev() {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            v.swap(i, (s >> 33) as usize % (i + 1));
        }
        v
    }

    /// A WAV built in the test is learned, kept, listed, and performed inside its own pitch
    /// range; a policy runs it by name. Seen failing four ways: with `learn_and_keep` not saving
    /// (no file), with the performer's range back on `character::PITCH_ST` (seed 0 spanned -23
    /// to 16.1 against the source's -17.3 to 10.1), with run_policy building its policy without
    /// the store ("no character named \"chirper\""), and with the runner
    /// looking its character up among the built-in ones (COARSE took 0 values).
    #[tokio::test]
    async fn a_built_wav_is_learned_kept_and_run_in_a_policy_by_name() {
        let dir = fresh("learn");
        chirps(&dir.join("recordings/chirps-a.wav"), 16);
        chirps(&dir.join("recordings/chirps-b.wav"), 12);
        let s = server_on(&dir);
        let v = json_of(&s.learn_character(args(json!({"name": "chirper", "files": ["chirps-a", "chirps-b.wav"], "description": " Built chirps. "}))).await.unwrap());
        let kept = dir.join("characters/chirper.json");
        assert_eq!(PathBuf::from(v["saved"].as_str().unwrap()), kept);
        assert!(kept.is_file());
        assert_eq!((v["name"].clone(), v["description"].clone(), v["replaced"].clone()), (json!("chirper"), json!("Built chirps."), json!(false)), "{v:#}");
        // 28 parts were built; a fade's first frame can stand as a syllable of its own.
        let syllables = v["syllables"].as_u64().unwrap();
        assert!((28..=40).contains(&syllables), "{v:#}");
        assert_eq!(v["files"].as_array().unwrap().iter().map(|f| f["syllables"].as_u64().unwrap()).sum::<u64>(), syllables);
        // A phrase per 4 parts: 4 in the first file and 3 in the second.
        assert_eq!(v["phrases"], json!(7), "{v:#}");
        assert!(v["classes"].as_u64().unwrap() >= 5 && v["contexts"].as_u64().unwrap() > v["classes"].as_u64().unwrap(), "{v:#}");
        let built_s = 16.0 * 0.16 + 12.0 * 0.16;
        assert!(v["seconds_read"].as_f64().unwrap() > built_s, "{v:#}");
        assert_eq!(v["characters"], json!(["chirp", "Bright", "Low", "Bramble", "chirper"]));

        // The file round-trips: what loads is what the call reported.
        let c: ps3300_core::character::Character = serde_json::from_str(&std::fs::read_to_string(&kept).unwrap()).unwrap();
        assert_eq!((c.syllables.len() as u64, c.classes.len() as u64, c.next.len() as u64), (syllables, v["classes"].as_u64().unwrap(), v["contexts"].as_u64().unwrap()));
        let loaded = Loaded::new(c).unwrap();

        // The source's pitch range, read here from the two WAVs: every sounding frame's pitch. A
        // tone's fade can read under the tone, so the range is wider than the 700 Hz to 1.8 kHz
        // the tones were built from, and most frames lie inside that.
        let mut source: Vec<f32> = Vec::new();
        for file in ["chirps-a.wav", "chirps-b.wav"] {
            let (x, sr) = ps3300_audio::wav::read_mono(&dir.join("recordings").join(file), None).unwrap();
            let t = ps3300_audio::syllables::track(&x, sr).unwrap();
            source.extend(t.st.iter().zip(&t.on).filter(|(_, on)| **on).map(|(st, _)| *st));
        }
        let (low, high) = source.iter().fold((f32::MAX, f32::MIN), |(l, h), &p| (l.min(p), h.max(p)));
        let st = |hz: f64| (12.0 * (hz / 1000.0).log2()) as f32;
        let built = st(SPAN_HZ[0]) - 0.35..=st(SPAN_HZ[1]) + 0.35;
        assert!(source.iter().filter(|p| built.contains(p)).count() * 10 >= source.len() * 9, "under 0.9 of the source reads inside the built span");
        let [lo, hi] = loaded.range_st();
        assert!((lo - low).abs() < 0.006 && (hi - high).abs() < 0.006, "the character spans {lo} to {hi}, the source {low} to {high}");
        // Its performance, strayed as far as it goes, stays inside the source's range.
        for seed in 0..5 {
            let mut p = Performer::new(seed);
            let sounding: Vec<f32> = (0..2000).map(|_| p.frame(&loaded, ps3300_core::character::Steer::stray(1.0))).filter(|f| f.on).map(|f| f.st).collect();
            assert!(sounding.len() > 300, "seed {seed}: {} frames sound", sounding.len());
            let (a, b) = sounding.iter().fold((f32::MAX, f32::MIN), |(l, h), &p| (l.min(p), h.max(p)));
            assert!(a >= low - 0.01 && b <= high + 0.01, "seed {seed}: the performance spans {a} to {b}, the source {low} to {high}");
        }

        // The built-ins come first, followed by the learned character.
        let listed = json_of(&s.learn_character(args(json!({"list": true}))).await.unwrap());
        let rows = listed["characters"].as_array().unwrap();
        assert_eq!(
            rows.iter().map(|r| (r["name"].as_str().unwrap(), r["built_in"].as_bool().unwrap())).collect::<Vec<_>>(),
            [("chirp", true), ("Bright", true), ("Low", true), ("Bramble", true), ("chirper", false)]
        );
        let chirper = rows.last().unwrap();
        assert_eq!((chirper["description"].clone(), chirper["syllables"].as_u64()), (json!("Built chirps."), Some(syllables)));
        let spec = json!({"name": "chirps on keys", "character": {"name": "chirper", "panel": 1},
            "rules": [{"id": "idle", "input": "voice_level_dbfs", "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "ch_volume", "panels": [3]}}]});
        let policy = Policy::from_json_with_files(&spec, s.policy_files()).unwrap();
        assert_eq!(policy.spec().character.as_ref().map(|c| c.name.as_str()), Some("chirper"));
        // A runner on that policy performs it: with key 84 held for 5 s, LEFT's COARSE and volume
        // move through the syllables.
        let mut runner = ps3300_core::policy::Runner::new(policy);
        let mut live = ps3300_core::HardwarePatch::default();
        let held = ps3300_core::policy::PolicyInputs { keys: vec![84], ..Default::default() };
        let (mut coarse, mut volume) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
        for tick in 1..=500 {
            for w in runner.tick(f64::from(tick) / 100.0, &held, &live) {
                live.set(w.target, w.cc, w.value);
                match (w.target, w.cc) {
                    (ps3300_core::CcTarget::Panel(0), ps3300_core::cc::panel::SG_COARSE) => coarse.insert(w.value),
                    (ps3300_core::CcTarget::Mixer, ps3300_core::cc::mixer::CH1_VOLUME) => volume.insert(w.value),
                    _ => false,
                };
            }
        }
        let report = runner.report();
        assert!(coarse.len() > 10 && volume.len() > 3, "COARSE took {} values and the volume {}: {report}", coarse.len(), volume.len());
        assert_eq!((report["character"]["name"].clone(), report["character"]["playing"].clone()), (json!("chirper"), json!(true)), "{report}");
        let ran =s.run_policy(Parameters(serde_json::from_value(json!({"policy": spec, "duration_s": 1.0, "dry_run": true})).unwrap())).await.unwrap();
        assert_ne!(ran.is_error, Some(true), "{}", text(&ran));

        // Learned again under the same name, it is replaced and says so.
        let again = json_of(&s.learn_character(args(json!({"name": "chirper", "files": ["chirps-a"]}))).await.unwrap());
        assert_eq!(again["replaced"], json!(true));
        assert!(again["description"].as_str().unwrap().starts_with("Learned from 1 recordings: "), "{again:#}");
        s.engine().shutdown();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A recital is taken for a learned character and refused for one whose file holds no order:
    /// run_policy, update_policy and replay_voice each name the character and the class, start
    /// nothing, and leave one warn line with the refusal's own text. The second
    /// character is the learned one with a class counted once more than it has syllables. Seen
    /// failing with the three warn lines taken out (no line for any of the three calls), and with
    /// the policy not checking the recital (run_policy took the spec).
    #[tokio::test]
    async fn a_recital_the_file_cannot_give_is_refused_and_logged() {
        let dir = fresh("recite");
        chirps(&dir.join("recordings/chirps-a.wav"), 40);
        let s = server_on(&dir);
        json_of(&s.learn_character(args(json!({"name": "chirper", "files": ["chirps-a"]}))).await.unwrap());
        let store = s.characters.as_ref().expect("the server keeps characters");
        let mut odd = learned::find("chirper", Some(store)).unwrap().character.clone();
        odd.name = "odd".into();
        let class = i32::from(odd.syllables[0].c);
        odd.next.iter_mut().find(|n| n.ctx.is_empty()).expect("the context of length 0").to.push(class);
        store.save(&odd).unwrap();
        let spec = |name: &str| {
            json!({"name": "recital", "character": {"name": name, "panel": 1, "recite": true},
                "rules": [{"id": "idle", "input": "voice_level_dbfs", "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "ch_volume", "panels": [3]}}]})
        };
        let (lines, guard) = crate::test_log::capture();
        let taken = s.run_policy(Parameters(serde_json::from_value(json!({"policy": spec("chirper"), "duration_s": 1.0, "dry_run": true})).unwrap())).await.unwrap();
        assert_ne!(taken.is_error, Some(true), "{}", text(&taken));
        assert_eq!(json_of(&taken)["policy"]["character"]["recite"], json!(true));
        assert_eq!(lines.with(&["refused"]), Vec::<String>::new());
        let why = "character: odd cannot recite, its file does not hold its recordings' order";
        let run = s.run_policy(Parameters(serde_json::from_value(json!({"policy": spec("odd"), "duration_s": 1.0, "dry_run": true})).unwrap())).await.unwrap();
        let update = s.update_policy(Parameters(serde_json::from_value(json!({"job_id": "none", "policy": spec("odd")})).unwrap())).await.unwrap();
        let replay = s.replay_voice(Parameters(serde_json::from_value(json!({"file": "chirps-a", "policy": spec("odd")})).unwrap())).await.unwrap();
        drop(guard);
        for (tool, r, ends) in [("run_policy", &run, "Nothing was started"), ("update_policy", &update, "The running policy is unchanged"), ("replay_voice", &replay, "Nothing was started")] {
            let said = text(r);
            assert!(r.is_error == Some(true) && said.contains(why) && said.contains("is counted more often than it has syllables") && said.ends_with(ends), "{tool}: {said}");
            let logged = lines.with(&["WARN", &format!("{tool} refused: "), why]);
            assert_eq!(logged.len(), 1, "{tool} leaves one warn line: {:?}", lines.all());
        }
        s.engine().shutdown();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Seen failing with `learned::MIN_SYLLABLES` at 1: the 3 chirps were kept as a character.
    #[tokio::test]
    async fn too_little_audio_is_refused_and_nothing_is_kept() {
        let dir = fresh("thin");
        chirps(&dir.join("recordings/three.wav"), 3);
        let s = server_on(&dir);
        let r = s.learn_character(args(json!({"name": "thin", "files": ["three"]}))).await.unwrap();
        assert_eq!(r.is_error, Some(true));
        let said = text(&r);
        assert!(said.contains("a character needs at least 20") && said.ends_with("Nothing was saved."), "{said}");
        assert!(!dir.join("characters/thin.json").exists());
        s.engine().shutdown();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An unknown name is refused by the policy tools with every name there is, kept ones too.
    /// Seen failing with `learned::find` answering any unknown name with chirp (run_policy
    /// took "whale"), and with each of the three tools building its policy without the store
    /// (its list omitted chirper).
    #[tokio::test]
    async fn an_unknown_character_is_refused_with_the_names_there_are() {
        let dir = fresh("unknown");
        chirps(&dir.join("recordings/chirps.wav"), 24);
        let s = server_on(&dir);
        let run = |name: &'static str| {
            let s = s.clone();
            async move {
                let spec = json!({"name": "keys", "character": {"name": name, "panel": 1},
                    "rules": [{"id": "idle", "input": "voice_level_dbfs", "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "ch_volume", "panels": [3]}}]});
                s.run_policy(Parameters(serde_json::from_value(json!({"policy": spec, "duration_s": 1.0, "dry_run": true})).unwrap())).await.unwrap()
            }
        };
        let r = run("whale").await;
        assert_eq!(r.is_error, Some(true));
        assert!(text(&r).contains("character: no character named \"whale\" (there is: chirp, Bright, Low, Bramble)"), "{}", text(&r));
        json_of(&s.learn_character(args(json!({"name": "chirper", "files": ["chirps"]}))).await.unwrap());
        let r = run("whale").await;
        let missing = "no character named \"whale\" (there is: chirp, Bright, Low, Bramble, chirper)";
        assert!(text(&r).contains(missing), "{}", text(&r));
        assert_ne!(run("chirper").await.is_error, Some(true));
        // update_policy and replay_voice build their policy with the kept characters too: the
        // refusal lists chirper, and update_policy gets past chirper's name to the job it lacks.
        let spec = |name: &str| {
            json!({"name": "keys", "character": {"name": name, "panel": 1},
                "rules": [{"id": "idle", "input": "voice_level_dbfs", "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "ch_volume", "panels": [3]}}]})
        };
        let update = |name: &'static str| {
            let (s, policy) = (s.clone(), spec(name));
            async move { text(&s.update_policy(Parameters(serde_json::from_value(json!({"job_id": "none", "policy": policy})).unwrap())).await.unwrap()) }
        };
        assert!(update("whale").await.contains(missing));
        assert!(update("chirper").await.contains("no running policy has job id none"));
        let replayed = s.replay_voice(Parameters(serde_json::from_value(json!({"file": "sing1b", "policy": spec("whale")})).unwrap())).await.unwrap();
        assert!(text(&replayed).contains(missing), "{}", text(&replayed));
        s.engine().shutdown();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Seen failing with the name check, the file count check and the list-alone check each taken
    /// out of the call in turn.
    #[tokio::test]
    async fn a_call_that_cannot_learn_says_why_and_keeps_nothing() {
        let dir = fresh("refusals");
        chirps(&dir.join("recordings/chirps.wav"), 24);
        std::fs::write(dir.join("recordings/notes.txt"), "x").unwrap();
        let s = server_on(&dir);
        let refused = |v: Value| {
            let s = s.clone();
            async move {
                let r = s.learn_character(args(v)).await.unwrap();
                assert_eq!(r.is_error, Some(true));
                text(&r)
            }
        };
        assert!(refused(json!({"files": ["chirps"]})).await.contains("name \"\" must be 1 to 24"));
        assert!(refused(json!({"name": "chirp", "files": ["chirps"]})).await.contains("built-in"));
        assert!(refused(json!({"name": "../x", "files": ["chirps"]})).await.contains("must be 1 to 24"));
        // A name that cannot be kept is refused before any file is looked for.
        assert!(refused(json!({"name": "X", "files": ["nothing-here"]})).await.contains("must be 1 to 24"));
        assert!(refused(json!({"name": "x"})).await.contains("files: 0 given"));
        assert!(refused(json!({"name": "x", "files": ["nothing-here"]})).await.contains("not in the voice corpus"));
        assert!(refused(json!({"name": "x", "files": ["notes.txt"]})).await.contains("does not end in .wav"));
        assert!(refused(json!({"name": "x", "files": ["/etc/hosts.wav"]})).await.ends_with("Nothing was saved."));
        assert!(refused(json!({"name": "x", "files": ["chirps"], "description": "d".repeat(401)})).await.contains("at most 400"));
        assert!(refused(json!({"list": true, "name": "x"})).await.contains("give it alone"));
        assert!(!dir.join("characters").exists(), "a refusal made the folder");
        // With no folder to keep one in, the built-in ones are still listed and nothing is learned.
        let bare = Ps3300McpServer::new(None, s.engine().clone(), PresetLibrary::new(dir.join("presets")));
        let listed = json_of(&bare.learn_character(args(json!({"list": true}))).await.unwrap());
        let rows = listed["characters"].as_array().unwrap();
        assert_eq!(rows.iter().map(|r| r["name"].as_str().unwrap()).collect::<Vec<_>>(), ["chirp", "Bright", "Low", "Bramble"]);
        assert!(rows.iter().all(|r| r["built_in"].as_bool() == Some(true)));
        assert_eq!(listed["folder"], Value::Null);
        // The tool's text names each of them.
        let tools = Ps3300McpServer::tool_definitions();
        let said = tools.iter().find(|t| t.name == "learn_character").and_then(|t| t.description.as_deref()).unwrap();
        for name in ps3300_core::character::NAMES {
            assert!(said.contains(name), "{name} is not in: {said}");
        }
        let r = bare.learn_character(args(json!({"name": "x", "files": ["chirps"]}))).await.unwrap();
        assert!(text(&r).contains("no data folder"));
        s.engine().shutdown();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A fit that cannot be scored says why, and a fit, refused or scored, saves nothing: no
    /// folder is made for characters. Seen failing eight ways. With each of five checks taken out
    /// in turn: a fit with files, with a description and with list were answered, one with no
    /// name was refused as an unknown character and one with no file as holding no syllable. With
    /// an unknown name answered as chirp ("whale" was scored), with a path outside the jail
    /// read as given (outside.wav was scored), and with the fit making the folder.
    ///
    /// Each refusal also leaves one warn line that holds its own text. Seen failing with the warn
    /// line taken out of `refuse` (no line for the fit with files) and with a scoring refusal
    /// returned past `refuse` (no line for "whale").
    ///
    /// A file with no syllable in it is refused alone, and beside another it has a row that says
    /// so and changes nothing in the whole but the files and seconds counted. Seen failing with
    /// that file answered and not refused, with its row left out, and with an empty recording
    /// taking a draw from the shuffles' generator (the whole's gap_bits moved).
    #[tokio::test]
    async fn a_fit_that_cannot_be_scored_says_why_and_saves_nothing() {
        let dir = fresh("fit-refusals");
        chirps(&dir.join("recordings/chirps.wav"), 24);
        std::fs::write(dir.join("recordings/notes.txt"), "x").unwrap();
        // A sound WAV beside recordings/, not in it: only the jail stands between it and a score.
        chirps(&dir.join("outside.wav"), 24);
        let s = server_on(&dir);
        let (lines, _kept) = crate::test_log::capture();
        let refused = |v: Value| {
            let (s, lines) = (s.clone(), lines.clone());
            async move {
                let before = lines.all().len();
                let r = s.learn_character(args(v)).await.unwrap();
                assert_eq!(r.is_error, Some(true), "{}", text(&r));
                let warned: Vec<String> = lines.all()[before..].iter().filter(|l| l.starts_with("WARN")).cloned().collect();
                assert_eq!(warned, [format!("WARN learn_character refused: {}", text(&r))], "a refusal leaves one warn line, holding its own text");
                text(&r)
            }
        };
        let said = refused(json!({"name": "chirp", "fit": ["chirps"], "files": ["chirps"]})).await;
        assert!(said.starts_with("fit and files: give one of them") && said.ends_with("Nothing was scored or saved."), "{said}");
        assert!(refused(json!({"name": "chirp", "fit": ["chirps"], "description": "d"})).await.starts_with("description: it goes with files"));
        assert!(refused(json!({"list": true, "fit": ["chirps"]})).await.starts_with("list: give it alone"));
        assert!(refused(json!({"fit": ["chirps"]})).await.starts_with("name: fit needs the character to score against"));
        let said = refused(json!({"name": "whale", "fit": ["chirps"]})).await;
        assert_eq!(said, "no character named \"whale\" (there is: chirp, Bright, Low, Bramble). Nothing was scored or saved.");
        assert!(refused(json!({"name": "chirp", "fit": []})).await.starts_with("fit: 0 given; give 1 to 64 WAV files"));
        assert!(refused(json!({"name": "chirp", "fit": vec!["chirps"; 65]})).await.starts_with("fit: 65 given; give 1 to 64 WAV files"));
        // Outside the jail by its full path and by a path that climbs out of recordings/.
        let outside = dir.join("outside.wav").canonicalize().unwrap();
        for path in [outside.to_str().unwrap(), "../outside.wav"] {
            let said = refused(json!({"name": "chirp", "fit": ["chirps", path]})).await;
            assert!(said.contains(&format!("{} is outside the allowed directories", outside.display())) && said.ends_with("Nothing was scored or saved."), "{said}");
        }
        assert!(refused(json!({"name": "chirp", "fit": ["nothing-here"]})).await.contains("not in the voice corpus"));
        assert!(refused(json!({"name": "chirp", "fit": ["notes.txt"]})).await.contains("does not end in .wav"));
        // The same sound inside the jail is scored, against a built-in character, and with no
        // folder to keep characters in there is still one to score against.
        let v = json_of(&s.learn_character(args(json!({"name": " chirp ", "fit": ["chirps"]}))).await.unwrap());
        assert_eq!((v["character"].clone(), v["built_in"].clone(), v["overall"]["files"].clone()), (json!("chirp"), json!(true), json!(1)), "{v:#}");
        let bare = Ps3300McpServer::new(None, s.engine().clone(), PresetLibrary::new(dir.join("presets"))).with_capture_jail(SaveJail::new("capture_last", Some(dir.join("recordings")), vec![]).require_extension("wav"));
        let unkept = json_of(&bare.learn_character(args(json!({"name": "chirp", "fit": ["chirps"]}))).await.unwrap());
        assert_eq!(unkept, v);
        for (alias, canonical) in [("bright", "Bright"), ("LOW", "Low")] {
            let fit = json_of(&bare.learn_character(args(json!({"name": alias, "fit": ["chirps"]}))).await.unwrap());
            assert_eq!(fit["character"], canonical, "{fit:#}");
            assert_eq!(fit["built_in"].as_bool(), Some(true), "{fit:#}");
        }
        // A burst in a file's first 10 ms and nothing after it: one frame sounds, and one frame
        // is no syllable. Alone the file is refused. Beside the chirps it has a row that says so,
        // and the whole reads as the chirps alone do, with both files and their seconds counted.
        let mut click = vec![0.0f32; SR as usize / 2];
        click[..100].fill(0.9);
        ps3300_audio::wav::write_mono(&dir.join("recordings/click.wav"), &click, SR).unwrap();
        let said = refused(json!({"name": "chirp", "fit": ["click"]})).await;
        assert_eq!(said, "no syllable was read in 1 recordings (0.5 s), so there is no order to score. Nothing was scored or saved.");
        let beside = json_of(&s.learn_character(args(json!({"name": "chirp", "fit": ["chirps", "click"]}))).await.unwrap());
        let row = &beside["files"][1];
        assert_eq!((row["syllables"].clone(), row["seconds"].clone(), row["reading"].clone()), (json!(0), json!(0.5), json!("No syllable was read in it.")), "{beside:#}");
        assert!(row["bits_per_syllable"].is_null() && row["gap_sd"].is_null() && row["sound_gap_sd"].is_null() && row["known_share"].is_null(), "{beside:#}");
        for (key, alone) in v["overall"].as_object().unwrap() {
            let whole = &beside["overall"][key];
            match key.as_str() {
                "files" => assert_eq!(whole, &json!(2), "{beside:#}"),
                "seconds" => assert!((whole.as_f64().unwrap() - alone.as_f64().unwrap() - 0.5).abs() < 0.011, "{beside:#}"),
                _ => assert_eq!(whole, alone, "{key} in {beside:#}"),
            }
        }
        assert!(!dir.join("characters").exists(), "a fit made the folder");
        s.engine().shutdown();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A character's own source recordings, scored against it, hold only classes it holds: the
    /// fit cuts and classes a recording as the learner did. And the fit saves nothing: the
    /// character's file is the one that was there. Seen failing with the fit classing each
    /// syllable a register off the learner's (a known share of 0.2632) and with the fit saving
    /// the character again (the same bytes under a new modified time).
    #[tokio::test]
    async fn a_fit_of_a_character_s_own_source_reads_every_class_as_known_and_saves_nothing() {
        let dir = fresh("fit-own");
        chirps(&dir.join("recordings/chirps-a.wav"), 16);
        chirps(&dir.join("recordings/chirps-b.wav"), 12);
        let s = server_on(&dir);
        let learned = json_of(&s.learn_character(args(json!({"name": "chirper", "files": ["chirps-a", "chirps-b"]}))).await.unwrap());
        let kept = dir.join("characters/chirper.json");
        let before = (std::fs::read(&kept).unwrap(), std::fs::metadata(&kept).unwrap().modified().unwrap());
        let v = json_of(&s.learn_character(args(json!({"name": "chirper", "fit": ["chirps-a", "chirps-b.wav"]}))).await.unwrap());
        assert_eq!((v["character"].clone(), v["built_in"].clone(), v["shuffles"].clone()), (json!("chirper"), json!(false), json!(1000)), "{v:#}");
        let all = &v["overall"];
        assert_eq!(all["known_share"], json!(1.0), "{v:#}");
        assert_eq!((all["files"].clone(), all["syllables"].clone(), all["phrases"].clone()), (json!(2), learned["syllables"].clone(), learned["phrases"].clone()), "{v:#}");
        let rows = v["files"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (row, source) in rows.iter().zip(learned["files"].as_array().unwrap()) {
            assert_eq!(row["known_share"], json!(1.0), "{v:#}");
            assert_eq!((&row["path"], &row["seconds"], &row["syllables"]), (&source["path"], &source["seconds"], &source["syllables"]), "{v:#}");
            assert!(!row["reading"].as_str().unwrap().contains("does not hold"), "{v:#}");
        }
        assert!(v["reads"].as_str().unwrap().contains("own source recordings read lower than new ones would"), "{v:#}");
        // Nothing was learned or saved: the folder holds the one file, as it was written.
        let names: Vec<_> = std::fs::read_dir(dir.join("characters")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["chirper.json"]);
        assert_eq!((std::fs::read(&kept).unwrap(), std::fs::metadata(&kept).unwrap().modified().unwrap()), before, "the fit wrote the character's file");
        s.engine().shutdown();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Through the whole tool, from WAVs. A character is learned from a cycle of 60 sounds; a new
    /// recording of 48 sounds in that cycle's order reads far under its own shuffles, and the same
    /// 48 sounds in another order read 2.6 bits a syllable higher. Measured: in order, 1.46 bits
    /// against 5.38 for its syllables shuffled, 24.1 standard deviations, and 3.95 for its whole
    /// sounds shuffled, 14.6; scrambled, 4.08 against 5.38 and 3.96.
    ///
    /// The scrambled recording still reads 7.8 standard deviations under its syllable shuffles,
    /// and the test holds that too, since it is where that gap stops meaning the order of the
    /// sounds: the reader cuts the 48 sounds into 74 syllables, a glide into two or three pieces,
    /// and those pieces stay in their order wherever the sound is moved to. A shuffle of
    /// syllables parts them, so a recording is told from those shuffles by the pieces alone.
    /// Against its whole sounds shuffled it reads 0.7 standard deviations over, 759 of 1000
    /// shuffles as low: level, which is what the second baseline is for.
    ///
    /// A file reads the same alone as beside another. Seen failing with each file's shuffles
    /// drawn on a seed by its place in the call (the second file read 8.18 standard deviations in
    /// the call and 7.77 alone), with the sound baseline left out of the result (no
    /// sound_gap_bits in the first row), and with every syllable passed on as a sound of its own
    /// (74 sounds in a row for 48).
    ///
    /// Each figure stands under its own name, and the whole gives the seconds of both files. Seen
    /// failing with the two baselines' means given under each other's name (the first row's
    /// gap_bits was not its shuffled_mean less its score), with their standard deviations given
    /// so (its gap_sd was not its gap_bits over its shuffled_sd), and with the whole's seconds
    /// taken from the first file (16.01 for the 32.02 of both).
    #[tokio::test]
    async fn a_recording_in_the_learned_order_reads_far_under_its_shuffles_and_a_scrambled_one_less() {
        let dir = fresh("fit-order");
        chirps_of(&dir.join("recordings/source.wav"), &(0..60).collect::<Vec<_>>());
        // A new take of the same cycle, begun elsewhere in it, and its sounds in another order.
        let again: Vec<usize> = (24..72).collect();
        chirps_of(&dir.join("recordings/ordered.wav"), &again);
        chirps_of(&dir.join("recordings/scrambled.wav"), &scrambled(again, 1));
        let s = server_on(&dir);
        json_of(&s.learn_character(args(json!({"name": "cycler", "files": ["source"]}))).await.unwrap());
        let v = json_of(&s.learn_character(args(json!({"name": "cycler", "fit": ["ordered", "scrambled"]}))).await.unwrap());
        let rows = v["files"].as_array().unwrap();
        let (ordered, mixed) = (&rows[0], &rows[1]);
        let figure = |row: &Value, key: &str| row[key].as_f64().unwrap_or_else(|| panic!("{key} in {row:#}"));
        for row in rows {
            assert_eq!((row["sounds"].clone(), row["syllables"].clone(), row["phrases"].clone(), row["known_share"].clone()), (json!(48), json!(74), json!(12), json!(1.0)), "{v:#}");
        }
        assert!(figure(ordered, "gap_bits") > 2.0 && figure(ordered, "gap_sd") > 12.0, "{v:#}");
        assert_eq!(ordered["shuffles_at_or_under"], json!(0), "{v:#}");
        assert!(ordered["reading"].as_str().unwrap().starts_with("The syllables stand in an order cycler's order predicts: 1.46 bits a syllable against 5.38 for the same syllables shuffled, 24.1 standard deviations under"), "{v:#}");
        assert!(figure(mixed, "bits_per_syllable") > figure(ordered, "bits_per_syllable") + 1.3, "{v:#}");
        assert!(figure(mixed, "gap_bits") < figure(ordered, "gap_bits") / 2.0, "{v:#}");
        // Where the gap to the syllable shuffles stops meaning the order of the sounds: the
        // scrambled recording keeps the pieces of each glide in order, and reads as a sign.
        assert!(figure(mixed, "gap_sd") > 3.0, "{v:#}");
        assert!(mixed["reading"].as_str().unwrap().starts_with("The syllables stand in an order cycler's order predicts: 4.08 bits a syllable against 5.38 for the same syllables shuffled, 7.8 standard deviations under"), "{v:#}");
        // The sound shuffles tell the two apart: the sounds in the learned order read far under
        // them, and the scrambled ones level with them, which the sentence says.
        assert!(figure(ordered, "sound_gap_bits") > 1.0 && figure(ordered, "sound_gap_sd") > 6.0, "{v:#}");
        assert_eq!(ordered["sound_shuffles_at_or_under"], json!(0), "{v:#}");
        assert!(ordered["reading"].as_str().unwrap().contains(" The order of the 48 unbroken sounds they were cut from is one cycler's order predicts: "), "{v:#}");
        assert!(figure(mixed, "sound_gap_sd").abs() < 2.0 && figure(mixed, "sound_gap_bits").abs() < 0.3, "{v:#}");
        assert!(mixed["sound_shuffles_at_or_under"].as_u64().unwrap() > 20, "{v:#}");
        let said = mixed["reading"].as_str().unwrap();
        assert!(said.contains(" The order of the 48 unbroken sounds they were cut from shows no sign of it: ") && said.ends_with(" The gap is then how the pieces inside a sound follow one another."), "{v:#}");
        let all = &v["overall"];
        assert_eq!((all["files"].clone(), all["sounds"].clone(), all["syllables"].clone(), all["phrases"].clone()), (json!(2), json!(96), json!(148), json!(24)), "{v:#}");
        assert!((figure(all, "seconds") - figure(ordered, "seconds") - figure(mixed, "seconds")).abs() < 0.016, "{v:#}");
        // Each figure stands under its own name, in both rows and in the whole: a gap is its own
        // baseline's mean less the score, in bits and in that baseline's standard deviations. The
        // two baselines lie over a bit apart here, so one given under the other's name shows.
        for part in [ordered, mixed, all] {
            let bits = figure(part, "bits_per_syllable");
            for [mean, sd, gap, gap_sd] in [["shuffled_mean", "shuffled_sd", "gap_bits", "gap_sd"], ["sound_shuffled_mean", "sound_shuffled_sd", "sound_gap_bits", "sound_gap_sd"]] {
                assert!((figure(part, mean) - bits - figure(part, gap)).abs() < 2e-4, "{gap} in {part:#}");
                assert!((figure(part, gap) / figure(part, sd) - figure(part, gap_sd)).abs() < 0.03, "{gap_sd} in {part:#}");
            }
            assert!(figure(part, "shuffled_mean") > figure(part, "sound_shuffled_mean") + 1.0, "{part:#}");
        }
        assert!(v["reads"].as_str().unwrap().contains("sound_gap_sd is against the same sounds shuffled whole"), "{v:#}");
        // The second file alone gives its row again, and the whole of a call of one file is that
        // file.
        let alone = json_of(&s.learn_character(args(json!({"name": "cycler", "fit": ["scrambled"]}))).await.unwrap());
        assert_eq!(&alone["files"][0], mixed, "a file reads the same alone as beside another");
        let keys = [
            "syllables",
            "sounds",
            "phrases",
            "bits_per_syllable",
            "shuffled_mean",
            "shuffled_sd",
            "gap_bits",
            "gap_sd",
            "shuffles_at_or_under",
            "sound_shuffled_mean",
            "sound_shuffled_sd",
            "sound_gap_bits",
            "sound_gap_sd",
            "sound_shuffles_at_or_under",
            "known_share",
            "reading",
        ];
        for key in keys {
            assert!(!mixed[key].is_null(), "{key} in {mixed:#}");
            assert_eq!(alone["overall"][key], mixed[key], "{key}");
        }
        s.engine().shutdown();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
