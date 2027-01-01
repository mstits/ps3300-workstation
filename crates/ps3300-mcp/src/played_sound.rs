//! A recorded tap, call or machine kept as phrases that a key plays. `ps3300_core::play_sound` fits
//! them; [`keep`] reads the recording, fits it, names what came out and keeps it in the phrases folder.
//! [`weave_kept`] puts a texture under a strike that is kept already. Each is one function for
//! voice_to_gesture's `play_from_a_key` and for Find a Sound in the window, so the two cannot differ.
//! [`movement_of`] reads how a recorded hum moves, for a player who wants that on such a sound.
//! Nothing is sent to the synth, and the recording is not needed again.

use std::fmt;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use ps3300_audio::voice;
use ps3300_core::expression::Expression;
use ps3300_core::phrase::{self, Phrase, PhraseFile, Store};
use ps3300_core::play_sound::{self, ErrorDb, Fitted, Heard, Kind, MOST_S, Way};
use ps3300_core::weave;
use rmcp::ErrorData;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::policy_tools::expression_of;
use crate::server::{Ps3300McpServer, fail, ok};
use crate::voice_tools::{MAX_READ_S, VoiceTake, load_take};

/// The most steps the level of a recording that is too long is given in.
const LEVELS: usize = 200;

/// One phrase that was kept.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptWay {
    pub kind: Kind,
    /// What it is kept as, and chosen by.
    pub name: String,
    /// Worked out from this unit's measured levels, not heard.
    pub error: ErrorDb,
    /// The key that plays it at the recording's pitch. No key of [`Kind::Still`] does: it has a steady
    /// spectrum and no tuning.
    pub key: u8,
    /// It plays on to its end after the key is let go.
    pub rings: bool,
}

/// What was made of a recording.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub heard: Heard,
    /// Where the sound starts in the file, s.
    pub starts_at_s: f64,
    /// The nearest first.
    pub ways: Vec<KeptWay>,
    /// The one steady tone colour, to hold the others against.
    pub still: Option<KeptWay>,
    /// The strike on the texture that was asked for, kept as NAME woven.
    pub woven: Option<PhraseFile>,
    /// The kinds that could not be made, and why.
    pub not_made: Vec<(Kind, String)>,
    /// What each phrase's file says it was made by, which tells the recording by a hash.
    pub made_by: Vec<String>,
}

/// A recording over [`MOST_S`], and the part of it that could be taken.
#[derive(Debug, Clone, PartialEq)]
pub struct TooLong {
    /// What was read of it, s: `voice_tools::MAX_READ_S` at the most, however long the file is.
    pub seconds: f64,
    /// Where its loudest [`MOST_S`] start, s.
    pub loudest_from_s: f64,
    /// Its level from start to end in even steps, 0 to 1 at the loudest.
    pub level: Vec<f32>,
}

/// Why nothing was kept.
#[derive(Debug, Clone, PartialEq)]
pub enum Refused {
    /// The name cannot be a phrase's.
    Name(String),
    /// There is a phrase of this name.
    Taken(String),
    /// The phrase of this name was kept, and is not there now.
    Gone(String),
    TooLong(TooLong),
    /// The recording could not be read. The reader's words, with the path.
    Unread(String),
    /// [`Halt::now`] came first.
    Halted,
    Other(String),
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Self::Other(why)
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(why) | Self::Unread(why) | Self::Other(why) => f.write_str(why),
            Self::Taken(name) => write!(f, "there is a phrase named {name:?} already. Choose another name"),
            Self::Gone(name) => write!(f, "there is no phrase named {name:?} any more. Make it again under another name"),
            Self::TooLong(long) => write!(f, "the sound is {:.1} s long. Choose {MOST_S} s of it or less with from_s and to_s", long.seconds),
            Self::Halted => f.write_str("it was stopped before anything was kept"),
        }
    }
}

#[derive(Debug, Default, PartialEq)]
enum Stage {
    #[default]
    Working,
    Halted,
    Kept,
}

/// Ends a [`keep`] or a [`weave_kept`] from another thread.
#[derive(Debug, Default)]
pub struct Halt(Mutex<Stage>);

impl Halt {
    /// Nothing is kept from here on. False if everything was kept before this came. A set that is being
    /// written at this moment is waited for, so there is all of it or nothing.
    pub fn now(&self) -> bool {
        let mut stage = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if *stage == Stage::Kept {
            return false;
        }
        *stage = Stage::Halted;
        true
    }

    fn unless_halted(&self, save: impl FnOnce() -> Result<(), String>) -> Result<(), Refused> {
        let mut stage = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if *stage == Stage::Halted {
            return Err(Refused::Halted);
        }
        save()?;
        *stage = Stage::Kept;
        Ok(())
    }
}

/// What the recording `name` played the way `way` is kept as: a [`Kind::name`] or [`weave::WAY`].
fn named(name: &str, way: &str) -> String {
    format!("{name} {way}")
}

/// A name a phrase can have and none has.
fn unused(store: &Store, name: String) -> Result<(), Refused> {
    phrase::check_name(&name).map_err(Refused::Name)?;
    if store.has(&name) { Err(Refused::Taken(name)) } else { Ok(()) }
}

/// What the strike of the recording `name` is kept as once there is a texture under it.
pub fn woven_name(name: &str) -> String {
    named(name, weave::WAY)
}

/// Whether a recording can be kept as `name`: every phrase made of it needs a name nothing has. The
/// woven one is made later, if at all, and one that is there would be another recording's.
pub fn free(store: &Store, name: &str) -> Result<(), Refused> {
    unused(store, woven_name(name))?;
    Kind::NEW.into_iter().chain([Kind::Still]).try_for_each(|kind| unused(store, named(name, kind.name())))
}

fn too_long(samples: &[f32], rate: u32, seconds: f64) -> TooLong {
    // The power in every 10 ms, and its sum over every stretch of MOST_S.
    let hop = (rate as usize / 100).max(1);
    let power: Vec<f64> = samples.chunks(hop).map(|c| c.iter().filter(|x| x.is_finite()).map(|x| f64::from(*x).powi(2)).sum()).collect();
    let span = (MOST_S * f64::from(rate) / hop as f64) as usize;
    let mut sum: f64 = power.iter().take(span).sum();
    let (mut most, mut from) = (sum, 0);
    for end in span..power.len() {
        sum += power[end] - power[end - span];
        if sum > most {
            (most, from) = (sum, end + 1 - span);
        }
    }
    let level: Vec<f64> = power.chunks(power.len().div_ceil(LEVELS).max(1)).map(|c| (c.iter().sum::<f64>() / c.len() as f64).sqrt()).collect();
    let loudest = level.iter().copied().fold(f64::MIN_POSITIVE, f64::max);
    TooLong {
        seconds,
        loudest_from_s: (from * hop) as f64 / f64::from(rate),
        level: level.iter().map(|v| (v / loudest) as f32).collect(),
    }
}

/// The samples and rate of a recording short enough to fit, and where in the file it starts, s.
fn short_sound(take: &VoiceTake) -> Result<(Vec<f32>, f64, f32), Refused> {
    let (samples, rate, offset) = load_take(take).map_err(Refused::Unread)?;
    let seconds = samples.len() as f64 / f64::from(rate);
    if seconds > MOST_S + 0.01 {
        let mut long = too_long(&samples, rate, seconds);
        long.loudest_from_s += f64::from(offset);
        return Err(Refused::TooLong(long));
    }
    Ok((samples, rate.into(), offset))
}

/// A struck sound on a texture: the app's own by name, or a WAV fitted on RIGHT alone.
fn woven_with(struck: &PhraseFile, texture: &str) -> Result<PhraseFile, String> {
    let on = if texture == weave::BREATH {
        weave::breath()
    } else {
        short_sound(&VoiceTake { wav: texture.to_owned(), ..Default::default() })
            .map_err(|no| match no {
                // from_s and to_s cut the tap, so a texture has to come short enough.
                Refused::TooLong(long) => format!("the sound is {:.1} s long. Give a WAV of {MOST_S} s or less", long.seconds),
                no => no.to_string(),
            })
            .and_then(|(x, rate, _)| play_sound::fit_one(&x, rate, [true, true, false], Kind::Breathed))
            .map_err(|why| format!("texture: {why}"))?
            .file
    };
    weave::weave(struck, &on)
}

/// Put `texture` under the strike that is kept as NAME struck, as it is kept, and keep that as NAME
/// woven. Every file there is stays as it was. Nothing is fitted again but a texture that is a WAV.
pub fn weave_kept(store: &Store, name: &str, texture: &str, halt: &Halt) -> Result<PhraseFile, Refused> {
    let (struck, woven) = (named(name, Kind::Struck.name()), woven_name(name));
    unused(store, woven.clone())?;
    let kept = store.load(&struck)?.ok_or_else(|| Refused::Gone(struck.clone()))?;
    let file = woven_with(kept.file(), texture)?;
    halt.unless_halted(|| store.save_new(&woven, &file).map(drop))?;
    tracing::info!("{struck:?} is woven with {texture:?} and kept as {woven:?}");
    Ok(file)
}

/// Read the recording, fit it, and keep every way there is to play it as a phrase in `store`, and its
/// strike on `texture` where one is given: all of them or none. The names are looked at first. It
/// blocks for seconds, and sends nothing to the synth.
pub fn keep(store: &Store, take: &VoiceTake, name: &str, leave: [bool; 3], texture: Option<&str>, halt: &Halt) -> Result<Kept, Refused> {
    free(store, name)?;
    let (samples, rate, offset) = short_sound(take)?;
    let Fitted { heard, ways, still, passed_over } = play_sound::fit(&samples, rate, leave)?;
    let none = "texture needs a sound with a pitch to strike, and this one has none. Leave texture out to keep it the other ways";
    let struck = || ways.iter().find(|w| w.kind == Kind::Struck).ok_or_else(|| none.to_owned());
    let woven = texture.map(|t| woven_with(&struck()?.file, t)).transpose()?;
    halt.unless_halted(|| {
        let mut kept = Vec::new();
        let fitted = ways.iter().chain(&still).map(|way| (way.kind.name(), &way.file));
        for (way, file) in fitted.chain(woven.iter().map(|file| (weave::WAY, file))) {
            match store.save_new(&named(name, way), file) {
                Ok(path) => kept.push(path),
                Err(why) => {
                    // All of them or none: half a set under the name would be in the way of the next try.
                    kept.iter().for_each(|path| drop(std::fs::remove_file(path)));
                    return Err(why);
                }
            }
        }
        Ok(())
    })?;
    let phrases = ways.len() + still.iter().count() + woven.iter().count();
    tracing::info!("a sound of {:.2} s is kept as {phrases} phrases named {name:?}", heard.seconds);
    let row = |way: &Way| KeptWay {
        kind: way.kind,
        name: named(name, way.kind.name()),
        error: way.error,
        key: way.file.key,
        rings: way.file.keyed.rings,
    };
    Ok(Kept {
        starts_at_s: f64::from(offset) + heard.from_s,
        heard,
        made_by: ways.iter().chain(&still).map(|way| way.file.made_by.clone()).collect(),
        ways: ways.iter().map(row).collect(),
        still: still.as_ref().map(row),
        woven,
        not_made: passed_over,
    })
}

/// Why there is no movement in a recording.
#[derive(Debug, Clone, PartialEq)]
pub enum NoMovement {
    /// It could not be read. The reader's words, with the path.
    Unread(String),
    /// A movement is shorter than [`MAX_READ_S`].
    TooLong,
    /// It is silent, or over before anything moves.
    Still(String),
}

/// How the recording at `path` moves, as the movement `name`: what voice_to_gesture's `save_expression`
/// keeps of a take, read by the same functions. It blocks while it reads, and keeps nothing. What the
/// file is called is not in it, since every client can read a movement that is kept.
pub fn movement_of(path: &Path, name: &str) -> Result<Expression, NoMovement> {
    let take = VoiceTake { wav: path.to_string_lossy().into_owned(), ..Default::default() };
    let (samples, rate, _) = load_take(&take).map_err(NoMovement::Unread)?;
    // One that is longer was cut there.
    if samples.len() as f32 >= MAX_READ_S * rate as f32 {
        return Err(NoMovement::TooLong);
    }
    expression_of(name, "a recording", &voice::analyze(&samples, rate)).map_err(NoMovement::Still)
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeySound {
    /// What to call it: up to 31 letters, digits, spaces, hyphens or underscores. Each phrase gets this name and its way.
    pub name: String,
    /// Panels to leave shut while it plays: 1 LEFT, 2 CENTER, 3 RIGHT. Default none.
    #[serde(default)]
    pub leave: Vec<u8>,
    /// Also keep NAME woven: its strike, then this texture for as long as the key is down. "breath" is the app's own.
    /// Or the path of a WAV of 0.05 to 4 s that goes on, such as a machine. It takes all three panels: not with leave.
    #[serde(default)]
    pub texture: Option<String>,
}

/// What the answer says of a woven sound, with the calls that play it.
fn about_woven(name: &str, texture: Option<&str>, file: &PhraseFile) -> Value {
    let policy = json!({ "name": name, "phrase": { "name": name } });
    let mut hummed = policy.clone();
    hummed["gesture"] = json!({ "expression": "Rising hum", "lanes": ["pitch"] });
    json!({
        "says": file.says,
        "texture": texture,
        "home_key": file.key,
        "run_policy": { "policy": policy },
        "run_policy_with_its_pitches_hummed": { "policy": hummed },
    })
}

fn panels_left(leave: &[u8]) -> Result<[bool; 3], String> {
    let mut out = [false; 3];
    for &p in leave {
        *out.get_mut(usize::from(p).wrapping_sub(1)).ok_or(format!("leave: panel {p} is not 1, 2 or 3"))? = true;
    }
    Ok(out)
}

impl Ps3300McpServer {
    pub(crate) async fn keep_played_sound(&self, take: &VoiceTake, want: &KeySound) -> Result<CallToolResult, ErrorData> {
        match self.played_sound(take, want).await {
            Ok(said) => ok(said),
            Err(why) => {
                tracing::warn!("no phrase was made of the sound: {why}");
                fail(why)
            }
        }
    }

    async fn played_sound(&self, take: &VoiceTake, want: &KeySound) -> Result<Value, String> {
        let store = self.phrases().ok_or("this server has no phrases folder to keep it in")?.clone();
        let leave = panels_left(&want.leave)?;
        if want.texture.is_some() && leave != [false; 3] {
            return Err("texture takes all three panels, so it does not go with leave".into());
        }
        let (struck_name, woven_name) = (named(&want.name, Kind::Struck.name()), woven_name(&want.name));
        if let Some(texture) = want.texture.clone().filter(|_| !store.has(&woven_name))
            && let Some(struck) = store.load(&struck_name)?
        {
            let by = struck.file().made_by.clone();
            let file = join_kept(&store, take, &want.name, struck, &texture).await?;
            self.sentences_came_from(&[by], take.wav.as_ref());
            return Ok(json!({
                "woven": about_woven(&woven_name, Some(&texture), &file),
                "next": format!("{struck_name:?} was kept before and is woven as it is. Call run_policy with woven's run_policy and play the keys."),
            }));
        }
        let take = VoiceTake { wav: take.wav.clone(), render: None, ..*take };
        let (name, texture, wav) = (want.name.clone(), want.texture.clone(), take.wav.clone());
        let keeping = tokio::task::spawn_blocking(move || keep(&store, &take, &name, leave, texture.as_deref(), &Halt::default()));
        let kept = keeping.await.map_err(|e| format!("the fit stopped: {e}"))?.map_err(|no| no.to_string())?;
        self.sentences_came_from(&kept.made_by, wav.as_ref());
        let row = |way: &KeptWay| {
            let mut row = json!({
                "way": way.kind,
                "says": way.kind.says(),
                "predicted_error_db": way.error,
                "rings_after_the_lift": way.rings,
                "run_policy": { "policy": { "name": way.name, "phrase": { "name": way.name } } },
            });
            if way.kind != Kind::Still {
                row["home_key"] = json!(way.key);
            }
            row
        };
        let mut said = json!({
            "heard": kept.heard,
            "starts_at_s": kept.starts_at_s,
            "ways": kept.ways.iter().map(row).collect::<Vec<_>>(),
            "for_comparison": kept.still.as_ref().map(row),
            "not_made": kept.not_made.iter().map(|(kind, why)| json!({ "way": kind, "why": why })).collect::<Vec<_>>(),
            "predicted": "The errors are worked out from this unit's measured levels, not heard. The nearest is first.",
            "next": "Call run_policy with one way's run_policy and play the keys. A way's home_key plays it at the recording's pitch. Add \"set\": {\"say\": true} to its phrase to hear it once with no key.",
        });
        if let Some(file) = &kept.woven {
            said["woven"] = about_woven(&woven_name, want.texture.as_deref(), file);
        }
        Ok(said)
    }
}

/// [`weave_kept`] for a client that names the recording too: `take` has to be the one `struck` was made
/// of. A file remembers its recording by a hash.
async fn join_kept(store: &Store, take: &VoiceTake, name: &str, struck: Phrase, texture: &str) -> Result<PhraseFile, String> {
    let take = VoiceTake { wav: take.wav.clone(), render: None, ..*take };
    let (store, name, texture) = (store.clone(), name.to_owned(), texture.to_owned());
    let weaving = tokio::task::spawn_blocking(move || {
        let (x, rate, _) = short_sound(&take).map_err(|no| no.to_string())?;
        let made_by = play_sound::fit_one(&x, rate, [false; 3], Kind::Struck).map(|way| way.file.made_by);
        if made_by.as_ref() != Ok(&struck.file().made_by) {
            return Err(format!("there is a phrase named {:?} already, made of another recording. Choose another name", struck.name()));
        }
        weave_kept(&store, &name, &texture, &Halt::default()).map_err(|no| no.to_string())
    });
    weaving.await.map_err(|e| format!("the weave stopped: {e}"))?
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ps3300_audio::{AudioHub, wav};
    use ps3300_core::cc::{self, mixer, panel};
    use ps3300_core::hardware::{CcTarget, HardwarePatch};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage};
    use rmcp::handler::server::wrapper::Parameters;

    use super::*;

    const RATE: u32 = 24_000;
    const OWN_VOLUME: u8 = 100;
    const OWN_RELEASE: u8 = 89;

    struct Rig {
        server: Ps3300McpServer,
        synth: FakeSynth,
        dir: PathBuf,
    }

    /// A run outlives a test that fails, and the test's runtime waits for it.
    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = self.server.engine().panic_confirmed(Duration::from_secs(2));
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn rig(tag: &str) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("played-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        // The player's own sound: LEFT open, with a release of 0.7.
        let mut own = HardwarePatch::default();
        own.set(CcTarget::Mixer, mixer::CH_VOLUME[0], OWN_VOLUME);
        own.set(CcTarget::Panel(0), panel::EM_RELEASE, OWN_RELEASE);
        let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&own));
        let config = EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), adopt_edit_buffer: true, ..Default::default() };
        let engine = Engine::start(config);
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let server = Ps3300McpServer::with_hub(Some(&dir), engine, PresetLibrary::new(dir.join("presets")), hub);
        Rig { server, synth, dir }
    }

    impl Rig {
        /// A tap whose three pitches fall 40 dB in 0.4 s, as a WAV.
        fn tap(&self, seconds: f32) -> String {
            let x: Vec<f32> = (0..(seconds * RATE as f32) as usize)
                .map(|i| {
                    let t = i as f32 / RATE as f32;
                    let tone = |hz: f32| (std::f32::consts::TAU * hz * t).sin();
                    0.2 * 10f32.powf(-5.0 * t) * (tone(500.0) + tone(1310.0) + tone(2290.0))
                })
                .collect();
            let path = self.dir.join("tap.wav");
            wav::write_mono(&path, &x, RATE).unwrap();
            path.display().to_string()
        }

        async fn call(&self, args: Value) -> Result<Value, String> {
            let done = self.server.voice_to_gesture(Parameters(serde_json::from_value(args).unwrap())).await.unwrap();
            said(&done)
        }

        fn volumes(&self) -> [u8; 3] {
            self.server.engine().read(|s| mixer::CH_VOLUME.map(|cc| s.live_patch.get(CcTarget::Mixer, cc)))
        }

        fn kept(&self) -> usize {
            std::fs::read_dir(self.dir.join("phrases")).map_or(0, |d| d.count())
        }

        /// Every phrase file, by its name, with what is in it.
        fn files(&self) -> BTreeMap<String, Vec<u8>> {
            let files = std::fs::read_dir(self.dir.join("phrases")).unwrap().map(|f| f.unwrap());
            files.map(|f| (f.file_name().into_string().unwrap(), std::fs::read(f.path()).unwrap())).collect()
        }

        /// Run what an answer says to call, up to where it stands shut and waits for a key.
        async fn runs(&self, way: &Value) -> String {
            until("the synth's own sound is read", || self.server.engine().image_on_synth().is_some()).await;
            let mut call = way["run_policy"].clone();
            call["duration_s"] = json!(20);
            let started = said(&self.server.run_policy(Parameters(serde_json::from_value(call).unwrap())).await.unwrap()).unwrap();
            until("it stands shut before a key", || self.server.engine().policy_status().is_some() && self.volumes() == [0; 3]).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            started["job_id"].as_str().unwrap().to_owned()
        }

        async fn cancels(&self, id: &str) {
            self.server.cancel_job(Parameters(serde_json::from_value(json!({ "job_id": id })).unwrap())).await.unwrap();
        }

        /// Hold key 60 for 100 ms and wait 20 more. The moment it went up.
        async fn taps(&self) -> Instant {
            self.synth.play_key(60, true);
            until("LEFT opens", || self.volumes()[0] > 0).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            self.synth.play_key(60, false);
            let up = Instant::now();
            tokio::time::sleep(Duration::from_millis(20)).await;
            up
        }

        /// The control changes of number `cc` sent since `from`: when, the channel and the value.
        fn sent(&self, from: Instant, cc: u8) -> Vec<(Instant, u8, u8)> {
            let of = |(at, m): (Instant, Vec<u8>)| (at >= from && m.len() == 3 && m[0] & 0xF0 == 0xB0 && m[1] == cc).then(|| (at, m[0] & 0x0F, m[2]));
            self.synth.received_timed().into_iter().filter_map(of).collect()
        }

        /// The moment the player's own volume went back to LEFT.
        async fn own_sound_back(&self, from: Instant) -> Instant {
            let back = || self.sent(from, mixer::CH_VOLUME[0]).into_iter().find(|s| s.2 == OWN_VOLUME).map(|s| s.0);
            until("the player's sound is back", || back().is_some()).await;
            back().unwrap()
        }
    }

    fn said(done: &CallToolResult) -> Result<Value, String> {
        let text = serde_json::to_value(done).unwrap()["content"][0]["text"].as_str().unwrap().to_owned();
        if done.is_error == Some(true) { Err(text) } else { Ok(serde_json::from_str(&text).unwrap()) }
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tap_is_played_from_a_key_with_the_recording_gone() {
        let r = rig("tap");
        let wav = r.tap(0.6);
        let made = r.call(json!({ "wav": wav, "play_from_a_key": { "name": "Tap" } })).await.unwrap();
        std::fs::remove_file(&wav).unwrap();
        let ways = made["ways"].as_array().unwrap();
        assert_eq!((ways.len(), &made["for_comparison"]["way"], r.kept()), (3, &json!("still"), 4), "{made:#}");
        assert_eq!((&made["heard"]["rings"], &ways[0]["way"]), (&json!(true), &json!("struck")), "{made:#}");
        let errors: Vec<f64> = ways.iter().map(|w| w["predicted_error_db"]["all"].as_f64().unwrap()).collect();
        assert!(errors.is_sorted(), "{errors:?}");

        // still is not tuned, so no key of it plays the recording's pitch.
        assert!(ways.iter().all(|w| w["home_key"].is_u64()) && made["for_comparison"].get("home_key").is_none(), "{made:#}");

        // What the answer says to call is what plays it.
        r.runs(&ways[0]).await;
        r.synth.play_key(60, true);
        until("all three panels sound", || r.volumes().iter().all(|v| *v > 0)).await;
        r.synth.play_key(60, false);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(r.volumes()[0] > 0, "the lift cut a sound that rings: {:?}", r.volumes());
        until("it has died away", || r.volumes() == [0; 3]).await;
    }

    /// LEFT's note rings on by its own envelope once the key is up. Stopped there, by Stop as by a cancel,
    /// the run closes the note and only then gives the player's sound back, so it is soon back. A second
    /// cancel gives it back at once and silences the synth with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn stopped_in_its_ring_left_is_closed_before_the_players_sound_comes_back() {
        let r = rig("stop");
        let made = r.call(json!({ "wav": r.tap(0.6), "play_from_a_key": { "name": "Tap" } })).await.unwrap();
        let struck = ps3300_core::phrase::find("Tap struck", r.server.phrases()).unwrap();
        let release = struck.patch().panel(0).unwrap().em_release.unwrap();
        let rings = Duration::from_secs_f64(ps3300_core::curves::EM_RELEASE.forward(release.into()).value / 1000.0);
        let soon = Duration::from_millis(600);
        assert!(rings > 4 * soon, "{rings:?}");

        for how in ["Stop", "a cancel"] {
            let id = r.runs(&made["ways"][0]).await;
            let up = r.taps().await;
            let stopped = Instant::now();
            if how == "Stop" { assert!(r.server.rest_window_policy(&id, "Stop was pressed")) } else { r.cancels(&id).await }
            until("it was shut", || mixer::CH_VOLUME.iter().all(|&cc| r.sent(stopped, cc).iter().any(|s| s.2 == 0))).await;
            let back = r.own_sound_back(stopped).await;
            let shorts = r.sent(stopped, panel::EM_RELEASE).into_iter().filter(|s| s.1 == 0 && s.0 < back && s.2 <= 6);
            let short = shorts.map(|s| s.0).next().unwrap_or_else(|| panic!("{how} left LEFT's note to ring"));
            assert!(back - short >= Duration::from_millis(60), "{how}: the player's sound came back {:?} after the note began to close", back - short);
            assert!(back - up < soon, "{how}: the player's sound came back {:?} after the lift", back - up);
            // It comes back as a control change or in the whole sound's dump, whichever is first.
            let held = || r.synth.edit_buffer().and_then(|image| image.cc(CcTarget::Panel(0), panel::EM_RELEASE));
            until("LEFT has its own release again", || held() == Some(OWN_RELEASE)).await;
            until("the run is over", || r.server.window_policy_ended(&id).is_some()).await;
            assert!(r.sent(stopped, cc::CC_ALL_SOUND_OFF).is_empty(), "{how} silenced a note that was to close by itself");
        }

        let id = r.runs(&made["ways"][0]).await;
        r.taps().await;
        let in_the_ring = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let again = Instant::now();
            r.cancels(&id).await;
            again
        };
        let ((), again) = tokio::join!(r.cancels(&id), in_the_ring);
        let back = r.own_sound_back(again).await;
        assert!(back - again < Duration::from_millis(300), "a second cancel waited {:?}", back - again);
        let off = r.sent(again, cc::CC_ALL_SOUND_OFF).into_iter().find(|s| s.1 == 0).expect("no All Sound Off on LEFT").0;
        assert!(off < back + Duration::from_millis(25), "LEFT was silenced {:?} after its volume came back", off - back);
    }

    /// All of them or none. The last name is taken by a link to nowhere, which the look at the names before
    /// the fit does not see.
    #[cfg(unix)]
    #[tokio::test]
    async fn one_that_cannot_be_kept_takes_the_others_with_it() {
        let r = rig("half");
        let phrases = r.dir.join("phrases");
        std::fs::create_dir_all(&phrases).unwrap();
        std::os::unix::fs::symlink(r.dir.join("nowhere"), phrases.join("Tap still.phrase.json")).unwrap();
        let why = r.call(json!({ "wav": r.tap(0.4), "play_from_a_key": { "name": "Tap" } })).await.unwrap_err();
        assert!(why.contains("Tap still"), "{why}");
        let there: Vec<String> = std::fs::read_dir(&phrases).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(there, ["Tap still.phrase.json"]);
    }

    /// Whoever ends a fit learns whether it was in time, and there is a whole set or nothing.
    #[test]
    fn a_halted_fit_keeps_nothing_and_a_kept_one_cannot_be_halted() {
        let r = rig("halt");
        let store = r.server.phrases().unwrap();
        let take = VoiceTake { wav: r.tap(0.4), ..Default::default() };
        let halt = Halt::default();
        assert!(halt.now());
        assert_eq!(keep(store, &take, "Tap", [false; 3], Some(weave::BREATH), &halt), Err(Refused::Halted));
        assert_eq!(r.kept(), 0);
        let halt = Halt::default();
        let kept = keep(store, &take, "Tap", [false; 3], Some(weave::BREATH), &halt).unwrap();
        assert!(!halt.now(), "it said in time with the files there");
        assert_eq!((kept.ways.len(), kept.woven.is_some(), r.kept()), (3, true, 5));
    }

    /// The part offered holds the loudest sound, lies in the file, and is counted from the file's start.
    #[test]
    fn a_long_recording_is_refused_with_its_loudest_part() {
        let r = rig("loudest");
        let mut x = vec![0.0f32; 10 * RATE as usize];
        for (at_s, gain) in [(1, 0.1), (9, 0.5)] {
            x[at_s * RATE as usize..][..4800].iter_mut().enumerate().for_each(|(i, v)| *v = gain * (i as f32 * 0.2).sin());
        }
        let path = r.dir.join("long.wav");
        wav::write_mono(&path, &x, RATE).unwrap();
        for from_s in [None, Some(2.0)] {
            let take = VoiceTake { wav: path.display().to_string(), from_s, ..Default::default() };
            let no = keep(r.server.phrases().unwrap(), &take, "Long", [false; 3], None, &Halt::default());
            let Err(Refused::TooLong(long)) = no else { panic!("{no:?}") };
            assert!((5.2..=6.0).contains(&long.loudest_from_s), "{}", long.loudest_from_s);
            assert_eq!(long.level.iter().copied().fold(0.0, f32::max), 1.0);
        }
        assert_eq!(r.kept(), 0);
    }

    #[tokio::test]
    async fn what_cannot_be_kept_is_refused_and_nothing_is_left_behind() {
        let r = rig("refused");
        let wav = r.tap(0.4);
        let refused = async |args: Value| r.call(args).await.unwrap_err();
        let named = |name: &str, leave: &[u8]| json!({ "wav": wav, "play_from_a_key": { "name": name, "leave": leave } });
        assert!(refused(named("no!", &[])).await.contains("letters, digits, spaces"));
        assert!(refused(named("a name of over thirty one letters", &[])).await.contains("1 to 40 letters"));
        assert!(refused(named("Tap", &[4])).await.contains("panel 4 is not 1, 2 or 3"));
        assert!(refused(named("Tap", &[1, 2, 3])).await.contains("every panel is left out"));
        for (field, value) in [("play", json!(true)), ("save_expression", json!("Tap moves"))] {
            let mut both = named("Tap", &[]);
            both[field] = value;
            assert!(refused(both).await.contains("leave out the rest"), "{field}");
        }
        assert_eq!(r.kept(), 0);

        let made = r.call(named("Tap", &[2, 3])).await.unwrap();
        assert_eq!(made["not_made"][0]["way"], "breathed", "{made:#}");
        let kept = r.kept();
        // One of the names in use is enough.
        assert!(refused(named("Tap", &[])).await.contains("a phrase named \"Tap struck\" already"));
        assert_eq!((kept, r.kept()), (3, 3));
        let long = r.tap(4.5);
        assert!(refused(json!({ "wav": long, "play_from_a_key": { "name": "Long" } })).await.contains("4.5 s long. Choose 4 s of it or less with from_s and to_s"));
        let part = r.call(json!({ "wav": long, "from_s": 0.0, "to_s": 0.5, "play_from_a_key": { "name": "Long" } })).await.unwrap();
        assert!(part["heard"]["seconds"].as_f64().unwrap() <= 0.5);
    }

    /// Noise that goes on, as a WAV in `dir`.
    fn machine(dir: &std::path::Path, seconds: f32) -> PathBuf {
        let mut x = 0x9e37_79b9u32;
        let hiss = std::iter::repeat_with(|| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            0.2 * (x as f32 / u32::MAX as f32 - 0.5)
        });
        let path = dir.join("machine.wav");
        wav::write_mono(&path, &hiss.take((seconds * RATE as f32) as usize).collect::<Vec<_>>(), RATE).unwrap();
        path
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tap_woven_with_a_breath_goes_on_while_a_hum_moves_its_pitches() {
        let r = rig("woven");
        let wav = r.tap(0.6);
        let made = r.call(json!({ "wav": wav, "play_from_a_key": { "name": "Tap", "texture": "breath" } })).await.unwrap();
        assert_eq!((made["ways"].as_array().unwrap().len(), r.kept()), (3, 5), "{made:#}");
        assert_eq!(made["woven"]["run_policy"]["policy"]["phrase"]["name"], "Tap woven");

        until("the synth's own sound is read", || r.server.engine().image_on_synth().is_some()).await;
        let mut call = made["woven"]["run_policy_with_its_pitches_hummed"].clone();
        call["duration_s"] = json!(20);
        let started = said(&r.server.run_policy(Parameters(serde_json::from_value(call).unwrap())).await.unwrap());
        assert!(started.is_ok(), "{started:?}");
        until("it stands shut before a key", || r.server.engine().policy_status().is_some() && r.volumes() == [0; 3]).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let key = made["woven"]["home_key"].as_u64().unwrap() as u8;
        let tuned = || r.server.engine().read(|s| s.live_patch.get(CcTarget::Panel(0), ps3300_core::cc::panel::SG_COARSE));
        let at_first = tuned();
        r.synth.play_key(key, true);
        until("the hum has moved LEFT's pitch", || tuned().abs_diff(at_first) > 20).await;
        // The tap alone would be over by now.
        assert!(r.volumes().iter().all(|v| *v > 0), "{:?}", r.volumes());
        r.synth.play_key(key, false);
        until("the breath has gone out", || r.volumes() == [0; 3]).await;
    }

    #[tokio::test]
    async fn a_texture_is_a_recording_that_goes_on_or_the_answer_says_why_not() {
        let r = rig("texture");
        let wav = r.tap(0.4);
        let machine = machine(&r.dir, 0.6).display().to_string();
        let with = |texture: &str| json!({ "wav": wav, "play_from_a_key": { "name": "Tap", "texture": texture } });
        let refused = async |args: Value| r.call(args).await.unwrap_err();
        let mut left = with("breath");
        left["play_from_a_key"]["leave"] = json!([3]);
        assert!(refused(left).await.contains("does not go with leave"));
        assert!(refused(with(&wav)).await.contains("the texture dies away by itself"));
        assert!(refused(with("nowhere.wav")).await.starts_with("texture: nowhere.wav"));
        // from_s and to_s cut the tap, so they are no help here.
        let long = r.dir.join("long");
        std::fs::create_dir_all(&long).unwrap();
        let why = refused(with(self::machine(&long, 4.5).to_str().unwrap())).await;
        assert_eq!(why, "texture: the sound is 4.5 s long. Give a WAV of 4 s or less");
        assert_eq!(r.kept(), 0);
        let made = r.call(with(&machine)).await.unwrap();
        assert_eq!((&made["woven"]["texture"], r.kept()), (&json!(machine), 5), "{made:#}");
        // The woven name alone in use is enough to refuse.
        for way in ["struck", "breathed", "voiced", "still"] {
            std::fs::remove_file(r.dir.join(format!("phrases/Tap {way}.phrase.json"))).unwrap();
        }
        assert!(refused(with("breath")).await.contains("a phrase named \"Tap woven\" already"));
        assert_eq!(r.kept(), 1);
    }

    /// A player hears the struck sound first, and then wants it to breathe.
    #[tokio::test]
    async fn a_texture_joins_a_sound_that_is_kept_already() {
        let r = rig("joins");
        let wav = r.tap(0.4);
        let ask = |name: &str, more: Value| {
            let mut args = json!({ "wav": wav, "play_from_a_key": { "name": name } });
            args["play_from_a_key"].as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            args
        };
        for name in ["Tap", "Bell"] {
            r.call(ask(name, json!({ "leave": [3] }))).await.unwrap();
        }
        let before = r.files();
        let made = r.call(ask("Tap", json!({ "texture": "breath" }))).await.unwrap();
        assert_eq!(made["woven"]["run_policy"]["policy"]["phrase"]["name"], "Tap woven", "{made:#}");
        let after = r.files();
        assert_eq!(after.len(), before.len() + 1);
        assert!(before.iter().all(|(name, text)| after[name] == *text), "a kept sound was changed");
        assert!(r.call(ask("Tap", json!({ "texture": "breath" }))).await.unwrap_err().contains("a phrase named \"Tap woven\" already"));

        // Another recording is not the sound that was heard under this name.
        assert_eq!(r.tap(0.5), wav);
        let why = r.call(ask("Bell", json!({ "texture": "breath" }))).await.unwrap_err();
        assert!(why.contains("\"Bell struck\"") && why.contains("another recording"), "{why}");
        assert_eq!(r.files(), after);
    }

    /// A player at the window names the sound and no recording. What is kept is what a client's call keeps,
    /// to the byte, and all of it or nothing.
    #[tokio::test]
    async fn a_player_and_a_client_get_the_same_woven_sound() {
        let [client, player] = ["weave-client", "weave-player"].map(rig);
        for r in [&client, &player] {
            r.call(json!({ "wav": r.tap(0.4), "play_from_a_key": { "name": "Tap" } })).await.unwrap();
        }
        let (store, before) = (player.server.phrases().unwrap(), player.files());
        let halted = Halt::default();
        assert!(halted.now());
        assert_eq!(weave_kept(store, "Tap", weave::BREATH, &halted), Err(Refused::Halted));
        assert_eq!(player.files(), before, "a halted one was kept");

        let halt = Halt::default();
        let started = Instant::now();
        let file = weave_kept(store, "Tap", weave::BREATH, &halt).unwrap();
        // Nothing is fitted, so the player waits for no longer than a press takes.
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert!(!halt.now(), "it said in time with the file there");
        client.call(json!({ "wav": client.tap(0.4), "play_from_a_key": { "name": "Tap", "texture": "breath" } })).await.unwrap();
        assert_eq!(player.files(), client.files());
        assert_eq!(store.load("Tap woven").unwrap().unwrap().file(), &file);

        let woven = player.files();
        assert_eq!(weave_kept(store, "Tap", weave::BREATH, &Halt::default()), Err(Refused::Taken("Tap woven".into())));
        assert_eq!(player.files(), woven, "a kept sound was changed");
        for way in ["struck", "breathed", "voiced", "still"] {
            std::fs::remove_file(player.dir.join(format!("phrases/Tap {way}.phrase.json"))).unwrap();
        }
        assert_eq!(free(store, "Tap"), Err(Refused::Taken("Tap woven".into())), "another recording would take over its breath");
        std::fs::remove_file(player.dir.join("phrases/Tap woven.phrase.json")).unwrap();
        assert_eq!(weave_kept(store, "Tap", weave::BREATH, &Halt::default()), Err(Refused::Gone("Tap struck".into())));
        assert_eq!((player.kept(), free(store, "Tap")), (0, Ok(())));
    }

    /// A hum on three rising notes of 0.8 s each, as a WAV of `seconds` with silence after them.
    fn hum(dir: &Path, seconds: usize) -> PathBuf {
        let mut phase = 0.0f32;
        let tone = |i: usize| {
            let t = i as f32 / RATE as f32;
            let (note, into) = ((t / 0.8) as usize, t % 0.8);
            let Some(up) = [0.0f32, 4.0, 7.0].get(note) else { return 0.0 };
            phase += std::f32::consts::TAU * 196.0 * (up / 12.0).exp2() / RATE as f32;
            let swell = (into / 0.1).min(1.0) * ((0.8 - into) / 0.1).min(1.0);
            0.2 * swell * (1..=6).map(|k| (k as f32 * phase).sin() / k as f32).sum::<f32>()
        };
        let path = dir.join("my secret song.wav");
        wav::write_mono(&path, &(0..seconds * RATE as usize).map(tone).collect::<Vec<_>>(), RATE).unwrap();
        path
    }

    /// A player who picks a hum in the window has the movement a client's call keeps, and the file's name is
    /// in neither.
    #[tokio::test]
    async fn a_player_and_a_client_take_the_same_movement_from_a_hum() {
        let r = rig("hum");
        let wav = hum(&r.dir, 3);
        let read = movement_of(&wav, "Mine").unwrap();
        r.call(json!({ "wav": wav, "save_expression": "Mine" })).await.unwrap();
        let kept = r.server.expressions().unwrap().load("Mine").unwrap().unwrap();
        assert_eq!((read.frame_s, &read.lanes), (kept.frame_s, &kept.lanes));
        for (at_s, up) in [(0.4, 0.0), (1.2, 4.0), (2.0, 7.0)] {
            assert!((read.pitch_at(at_s) - up).abs() < 0.3, "{} at {at_s} s", read.pitch_at(at_s));
        }
        assert!(!read.to_text().contains("secret") && !kept.to_text().contains("secret"), "{}", read.to_text());
    }

    #[test]
    fn a_recording_with_no_movement_in_it_says_which_way() {
        let r = rig("no-movement");
        let quiet = r.dir.join("quiet.wav");
        wav::write_mono(&quiet, &[0.0; RATE as usize], RATE).unwrap();
        assert!(matches!(movement_of(&quiet, "Mine"), Err(NoMovement::Still(_))));
        assert!(matches!(movement_of(&r.dir.join("gone.wav"), "Mine"), Err(NoMovement::Unread(_))));
        assert_eq!(movement_of(&hum(&r.dir, 61), "Mine"), Err(NoMovement::TooLong));
    }

    /// A client names files only in the folder the player has granted, and the texture is one of them.
    #[tokio::test]
    async fn a_client_cannot_name_any_file_as_the_texture() {
        let r = rig("texture-gate");
        let shared = r.dir.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let (inside, outside) = (machine(&shared, 0.1).canonicalize().unwrap(), machine(&r.dir, 0.1));
        r.server.hub().set_agent_input_from_window(Some(&shared)).unwrap();
        let asked = |texture: &str| {
            let mut args = json!({ "wav": "machine.wav", "play_from_a_key": { "name": "Tap", "texture": texture } });
            r.server.approve_input_paths("voice_to_gesture", args.as_object_mut().unwrap()).map(|()| args["play_from_a_key"]["texture"].clone())
        };
        assert_eq!(asked("breath").unwrap(), "breath");
        assert_eq!(asked("machine.wav").unwrap(), json!(inside));
        assert!(asked(outside.to_str().unwrap()).unwrap_err().contains("approved input folder"));
    }
}
