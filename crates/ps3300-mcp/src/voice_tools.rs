//! The voice tools: capture_voice records a hum or a sung line from an audio hub input, and
//! voice_to_patch, voice_to_trajectory and voice_to_gesture turn a take into a patch, a played
//! line or a gesture. They sit on their own router (`voice_router`), joined to the main one in
//! `server.rs`. The analysis is `ps3300_audio::voice`; the mapping through the measured laws is
//! `crate::voice_map`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use ps3300_audio::render::{self, BAND_COLOR, BandMarker, F0_COLOR, F1_COLOR, F2_COLOR, Overlay, SpectrogramOptions};
use ps3300_audio::voice::{self, VoiceAnalysis};
use ps3300_audio::{GuardPolicy, HubInput, Recorder, Role, wav};
use ps3300_midi::Engine;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::clock::unix_ms;
use crate::server::{PANEL_NEEDS_MULTI_CHANNEL, Ps3300McpServer, Use, fail, ok, panel_indices};
use crate::voice_map::{self, CEILINGS, Harmony, VoiceMode};

/// Longest take capture_voice records, and longest span the other voice tools read, seconds.
pub const MAX_CAPTURE_S: f32 = 30.0;
pub const MAX_READ_S: f32 = 60.0;
/// Largest WAV the voice tools read.
pub const MAX_WAV_BYTES: u64 = 256 * 1024 * 1024;
/// Once its recorder has started, an input must show new samples within this long, or nobody
/// is asked to sing.
pub const WRITING_TIMEOUT: Duration = Duration::from_millis(500);
/// A take whose loudest sample is under this is silence, dBFS.
const SILENT_TAKE_DBFS: f32 = -60.0;
/// Notes listed in a result, at most.
const MAX_LISTED_NOTES: usize = 64;

// ---------------------------------------------------------------------------
// Parameters
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureVoiceParams {
    /// Which audio hub input to record: "mic" (default) or "synth".
    #[serde(default)]
    pub input: Option<String>,
    /// Seconds to record after SING NOW, 0.5 to 30. Default 6.
    #[serde(default)]
    pub seconds: Option<f32>,
    /// Seconds of GET READY countdown on the GUI banner before recording, 0 to 5. Default 3.
    #[serde(default)]
    pub countdown_s: Option<f32>,
    /// Where to write the WAV (mono 32-bit float). A relative path lands under recordings/ in the app data directory;
    /// an absolute path must lie under it or under a directory listed in PS3300_SAVE_DIRS. Must end in .wav. Default
    /// voice/voice-<unix ms>.wav.
    #[serde(default)]
    pub save_wav: Option<String>,
    /// true adds a spectrogram PNG of the take, with f0 (white), F1 (cyan) and F2 (green) drawn over it, as an image
    /// block. Default false.
    #[serde(default)]
    pub render: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct VoiceTake {
    /// The voice take: a WAV file, such as capture_voice's saved_wav or any recording of a hum or a sung line.
    pub wav: String,
    /// 1-based channel of a multichannel WAV. Default: the channels averaged.
    #[serde(default)]
    pub wav_channel: Option<u16>,
    /// Start of the span to read, seconds into the file. Default 0.
    #[serde(default)]
    pub from_s: Option<f32>,
    /// End of the span, seconds into the file. Default the end; at most 60 s after from_s.
    #[serde(default)]
    pub to_s: Option<f32>,
    /// true adds a spectrogram PNG of the span (f0 white, F1 cyan, F2 green; proposed resonator bands as red dashes)
    /// as an image block. Default false.
    #[serde(default)]
    pub render: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VoiceToPatchParams {
    #[serde(flatten)]
    pub take: VoiceTake,
    /// Panels to set, 1 LEFT, 2 CENTER, 3 RIGHT. Default all three.
    #[serde(default)]
    pub panels: Option<Vec<u8>>,
    /// "full" (default): waveform, footage, tuning, cutoff, resonators from F1 to F3, envelope and vibrato.
    /// "articulation_only": leaves the sound alone and returns the voice's vibrato (MG1 rate as a patch, depth delayed
    /// per note) and swell (attack per note) as play_midi_file note_automation entries.
    #[serde(default)]
    pub mode: Option<VoiceMode>,
    /// articulation_only: the MIDI track index (from play_midi_file dry_run) whose onsets drive the note_automation.
    /// Default 0.
    #[serde(default)]
    pub track: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HarmonyPart {
    /// Panel that plays this part: 1 LEFT, 2 CENTER, 3 RIGHT. Not the melody's panel.
    pub panel: u8,
    /// Interval from each melody key, semitones (-24 to 24), e.g. -5 for a fourth below. Keys are folded into 48 to 96.
    pub semitones: i32,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VoiceToTrajectoryParams {
    #[serde(flatten)]
    pub take: VoiceTake,
    /// Panel that plays the sung notes: 1 LEFT (default), 2 CENTER, 3 RIGHT. Needs multi-channel MIDI mode to play.
    #[serde(default)]
    pub panel: Option<u8>,
    /// Parts on the other panels, each playing the melody's rhythm at a fixed interval.
    #[serde(default)]
    pub harmony: Vec<HarmonyPart>,
    /// true (default): harmony panels follow the melody's FINE and COARSE lanes, so they bend with it. false holds
    /// them steady.
    #[serde(default)]
    pub bend_harmony: Option<bool>,
    /// true starts the trajectory now (one undo step, level guard on); false (default) only returns it for
    /// play_trajectory.
    #[serde(default)]
    pub play: Option<bool>,
    /// Trajectory name. Default "Voice line".
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VoiceToGestureParams {
    #[serde(flatten)]
    pub take: VoiceTake,
    /// Panels the gesture drives, 1 to 3. Default all three. Fewer than three needs multi-channel MIDI mode to play.
    #[serde(default)]
    pub panels: Option<Vec<u8>>,
    /// MIDI key held through the gesture (48 to 96). Default the take's median note, folded into the keyboard.
    #[serde(default)]
    pub key: Option<u8>,
    /// Mixer volume at the take's loudest moment, 0.35 to 0.95. Default 0.8.
    #[serde(default)]
    pub max_volume: Option<f32>,
    /// true starts the trajectory now (one undo step, level guard on); false (default) only returns it.
    #[serde(default)]
    pub play: Option<bool>,
    /// Trajectory name. Default "Voice gesture".
    #[serde(default)]
    pub name: Option<String>,
    /// Also keep how the take moves (rhythm, accent, brightness, pitch, decay; no sound) under this name, for a
    /// policy's gesture to play on any sound. A name in use is refused, in capitals or not.
    #[serde(default)]
    pub save_expression: Option<String>,
    /// Instead of a trajectory: three different ways to play the WAV's sound (a tap, a call, a machine; up to 4 s) from
    /// the keys, and a still one to compare. Each is kept as a phrase that run_policy plays, with its predicted error.
    /// Plays nothing. Goes with wav, wav_channel, from_s and to_s only.
    #[serde(default)]
    pub play_from_a_key: Option<crate::played_sound::KeySound>,
    /// Instead of a trajectory: up to 4 s of speech in the WAV, learned as a sentence that run_policy says from a
    /// key. It takes seconds and runs as a job (get_job, cancel_job). Plays nothing. Goes with wav, wav_channel,
    /// from_s and to_s only.
    #[serde(default)]
    pub say_from_a_key: Option<crate::plan_tools::KeySentence>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn r1(x: f32) -> f32 {
    (x * 10.0).round() / 10.0
}

fn set_banner(engine: &Engine, title: &str, text: String) {
    engine.write(|s| {
        s.assistant_banner.patch_name = title.to_string();
        s.assistant_banner.rationale = text;
    });
}

/// Hand the take's formant path to the GUI's vowel chart. `wav` is the take's path; the chart
/// shows its file name.
fn publish_trail(engine: &Engine, v: &VoiceAnalysis, wav: &str) {
    let source = std::path::Path::new(wav).file_name().map_or_else(|| wav.to_string(), |n| n.to_string_lossy().into_owned());
    let trail = Arc::new(voice_map::voice_trail(v, &source));
    engine.write(|s| s.voice_trail = Some(trail));
}

/// Record `seconds` from `input` once it is seen writing. The GUI banner counts down, then says
/// SING NOW only after the recorder's sample count has risen; an input that does not write is
/// refused before anyone is asked to sing. Returns the samples from SING NOW on, the rate and
/// what the writing check saw.
pub(crate) fn record_voice(engine: &Engine, input: Arc<HubInput>, seconds: f32, countdown_s: f32, consent: &ps3300_audio::consent::Recording) -> Result<(Vec<f32>, u32, Value), String> {
    let mut left = countdown_s;
    while left > 0.0 {
        consent.check()?;
        set_banner(
            engine,
            "GET READY",
            format!("Voice take from {}: sing in {:.0} s. Headphones on, so the synth stays out of the mic.", input.device, left.ceil()),
        );
        let step = left.min(1.0);
        std::thread::sleep(Duration::from_secs_f32(step));
        left -= step;
    }
    let not_writing = |what: String| {
        let msg = format!(
            "{} is not writing: {what}. Nothing was recorded and nobody was asked to sing. Check the device and, on \
             macOS, the microphone permission for this app.",
            input.device
        );
        set_banner(engine, "VOICE TAKE STOPPED", msg.clone());
        msg
    };
    consent.check()?;
    let rec = Recorder::on_input_within(input.clone(), false, WRITING_TIMEOUT)
        .map_err(|_| not_writing(format!("no buffer arrived within {} ms of the recorder starting", WRITING_TIMEOUT.as_millis())))?;
    let s0 = rec.samples_recorded();
    let deadline = Instant::now() + WRITING_TIMEOUT;
    while rec.samples_recorded() <= s0 {
        if let Err(e) = consent.check() {
            let _ = rec.stop();
            set_banner(engine, "VOICE TAKE STOPPED", e.clone());
            return Err(e);
        }
        if Instant::now() >= deadline {
            let _ = rec.stop();
            return Err(not_writing(format!(
                "samples_recorded stayed at {s0} for {} ms after the recorder started",
                WRITING_TIMEOUT.as_millis()
            )));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let sr = rec.sample_rate;
    let from = rec.samples_recorded();
    set_banner(engine, "SING NOW", format!("Recording {seconds:.1} s from {}.", input.device));
    let want = (seconds * sr as f32).round() as usize;
    let until = Instant::now() + Duration::from_secs_f32(seconds + 2.0);
    while rec.samples_recorded() < from + want && Instant::now() < until {
        if let Err(e) = consent.check() {
            let _ = rec.stop();
            set_banner(engine, "VOICE TAKE STOPPED", e.clone());
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let live = rec.samples_recorded();
    let recording = rec.stop()?;
    let end = (from + want).min(recording.samples.len());
    let samples = recording.samples[from.min(end)..end].to_vec();
    set_banner(engine, "VOICE TAKE DONE", format!("{:.1} s recorded from {}.", samples.len() as f32 / sr as f32, input.device));
    let check = json!({
        "samples_when_started": s0,
        "samples_at_sing_now": from,
        "stalled_during_take": live < from + want,
    });
    Ok((samples, sr, check))
}

/// The span of a WAV a voice tool reads: (samples, rate, seconds into the file it starts at).
pub(crate) fn load_take(t: &VoiceTake) -> Result<(Vec<f32>, u32, f32), String> {
    let path = PathBuf::from(&t.wav);
    let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    // A FIFO or a device passes the size check (it reads as 0 bytes) and would hold the read open.
    if !meta.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    if meta.len() > MAX_WAV_BYTES {
        return Err(format!("{} is {} bytes; at most {MAX_WAV_BYTES}", path.display(), meta.len()));
    }
    let channel = match t.wav_channel {
        Some(0) => return Err("wav_channel is 1-based".into()),
        c => c.map(|c| c - 1),
    };
    let (x, sr) = wav::read_mono(&path, channel)?;
    let len_s = x.len() as f32 / sr.max(1) as f32;
    let from = t.from_s.unwrap_or(0.0);
    let to = t.to_s.unwrap_or(len_s).min(len_s).min(from + MAX_READ_S);
    if !(from.is_finite() && to.is_finite()) || from < 0.0 || to <= from {
        return Err(format!("the span {from} to {to} s is empty; the file lasts {len_s:.2} s"));
    }
    let (a, b) = ((from * sr as f32).round() as usize, ((to * sr as f32).round() as usize).min(x.len()));
    Ok((x[a.min(b)..b].to_vec(), sr, from))
}

/// The analysis, as a result reports it: notes listed compactly, timbre and warnings.
fn voice_summary(v: &VoiceAnalysis) -> Value {
    let notes: Vec<Value> = v
        .notes
        .iter()
        .take(MAX_LISTED_NOTES)
        .map(|n| {
            let mut o = json!({
                "start_s": n.start_s, "end_s": n.end_s, "sung": voice_map::note_name(i32::from(n.nearest)), "midi": n.midi,
                "cents_off": n.cents_off, "key": n.key, "level_dbfs": n.level_dbfs,
            });
            if let Some(r) = n.onset_rise_ms {
                o["onset_rise_ms"] = json!(r);
            }
            if let Some(r) = n.release_ms {
                o["release_ms"] = json!(r);
            }
            if let Some(g) = n.glide_in_semitones.filter(|g| g.abs() >= 0.1) {
                o["glide_in_semitones"] = json!(g);
            }
            if let Some(vb) = &n.vibrato {
                o["vibrato"] = json!(vb);
            }
            o
        })
        .collect();
    json!({
        "duration_s": v.duration_s,
        "peak_dbfs": v.peak_dbfs,
        "note_count": v.notes.len(),
        "notes": notes,
        "median_note": v.median_midi().map(|m| voice_map::note_name(m.round() as i32)),
        "timbre": v.timbre,
        "warnings": v.warnings,
    })
}

/// A spectrogram of `x` with the analysis drawn over it, as an image block.
fn picture(x: &[f32], sr: u32, v: Option<&VoiceAnalysis>, bands: &[(String, f32)]) -> Result<ContentBlock, String> {
    let png = picture_png(x, sr, v, bands)?;
    Ok(ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(png), "image/png"))
}

/// A saved take read as the voice tools read one (its first [`MAX_READ_S`] seconds, the
/// channels averaged) and analysed: the samples, the sample rate and the analysis.
pub(crate) fn analyse_saved(path: &std::path::Path) -> Result<(Vec<f32>, u32, VoiceAnalysis), String> {
    let t = VoiceTake { wav: path.display().to_string(), wav_channel: None, from_s: None, to_s: None, render: None };
    let (x, sr, _) = load_take(&t)?;
    let v = voice::analyze(&x, sr);
    Ok((x, sr, v))
}

/// The analysis as capture_voice reports it.
pub(crate) fn saved_summary(v: &VoiceAnalysis) -> Value {
    voice_summary(v)
}

/// The spectrogram capture_voice draws with render true (f0 white, F1 cyan, F2 green), as PNG bytes.
pub(crate) fn picture_png(x: &[f32], sr: u32, v: Option<&VoiceAnalysis>, bands: &[(String, f32)]) -> Result<Vec<u8>, String> {
    let mut overlays = Vec::new();
    if let Some(v) = v {
        let line = |label: &str, color, get: &dyn Fn(&voice::VoiceFrame) -> Option<f32>| Overlay {
            label: label.into(),
            color,
            points: v.frames.iter().map(|f| (f.t_s, get(f))).collect(),
        };
        overlays.push(line("f0", F0_COLOR, &|f| f.midi.map(ps3300_audio::analysis::midi_to_hz)));
        if v.has_formants() {
            overlays.push(line("F1", F1_COLOR, &|f| f.f1_hz));
            overlays.push(line("F2", F2_COLOR, &|f| f.f2_hz));
        }
    }
    let marks: Vec<BandMarker> = bands.iter().map(|(label, hz)| BandMarker { label: label.clone(), hz: *hz, color: BAND_COLOR }).collect();
    render::render(x, sr, &SpectrogramOptions::default(), &overlays, &marks).to_png()
}

/// `ok(v)`, with a spectrogram after it when asked.
fn ok_with_picture(v: Value, pic: Option<Result<ContentBlock, String>>) -> Result<CallToolResult, ErrorData> {
    let mut r = ok(v)?;
    match pic {
        Some(Ok(block)) => r.content.push(block),
        Some(Err(e)) => r.content.push(ContentBlock::text(format!("spectrogram not drawn: {e}"))),
        None => {}
    }
    Ok(r)
}

/// Load and analyse a take off the async runtime.
async fn analyse_take(take: &VoiceTake) -> Result<(Vec<f32>, u32, f32, VoiceAnalysis), String> {
    let t = VoiceTake { wav: take.wav.clone(), wav_channel: take.wav_channel, from_s: take.from_s, to_s: take.to_s, render: None };
    tokio::task::spawn_blocking(move || {
        let (x, sr, offset) = load_take(&t)?;
        let v = voice::analyze(&x, sr);
        Ok((x, sr, offset, v))
    })
    .await
    .map_err(|e| format!("analysis task failed: {e}"))?
}

fn panel_list(panels: &Option<Vec<u8>>) -> Result<Vec<usize>, String> {
    let mut v = panel_indices(panels)?;
    v.sort_unstable();
    v.dedup();
    Ok(v)
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

#[tool_router(router = voice_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// capture_voice's description in full, served under the guide's Tool details.
    pub(crate) const CAPTURE_VOICE_DETAILS: &str = "With microphone permission in Settings, record a hum or a sung line from an audio hub input (the mic by default) and read it: notes, \
        onset and release, vibrato, keys folded into 48 to 96, formants F1 to F3, centroid and tilt. The GUI banner counts \
        down, then shows SING NOW only once the recorder is seen writing (its sample count rising); an input that does not \
        write is refused before anyone is asked to sing. The take is saved through the recordings jail. A closed-mouth hum \
        gives pitch, vibrato and dynamics but no formants: sing an open vowel for those. Then call voice_to_patch, \
        voice_to_trajectory or voice_to_gesture with wav = saved_wav. A file already at save_wav is replaced. Plays \
        nothing and needs no control of the synth, but it asks someone to sing, so it is refused while a job or a direct \
        recording call is recording and while another session has control; while it records, no other take starts.";

    #[tool(description = "With microphone permission in Settings, record a hum or a sung line from an audio hub input (the mic by default) and read it: notes, onset \
        and release, vibrato, keys folded into 48 to 96, formants F1 to F3, centroid and tilt. SING NOW shows only once the \
        recorder is seen writing. A closed-mouth hum gives no formants: sing an open vowel for those. Then call \
        voice_to_patch, voice_to_trajectory or voice_to_gesture with wav = saved_wav. Plays nothing and needs no control, but \
        it is refused while another recording runs or another session has control. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false))]
    async fn capture_voice(&self, params: Parameters<CaptureVoiceParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("capture_voice");
        let p = params.0;
        let seconds = p.seconds.unwrap_or(6.0);
        if !(0.5..=MAX_CAPTURE_S).contains(&seconds) {
            return fail(format!("seconds {seconds} is outside 0.5 to {MAX_CAPTURE_S}"));
        }
        let countdown = p.countdown_s.unwrap_or(3.0);
        if !(0.0..=5.0).contains(&countdown) {
            return fail(format!("countdown_s {countdown} is outside 0 to 5"));
        }
        let role = match p.input.as_deref() {
            None => Role::Mic,
            Some(s) => match Role::parse(s) {
                Some(r) => r,
                None => return fail(format!("input {s:?} is not \"mic\" or \"synth\"")),
            },
        };
        let requested = p.save_wav.clone().unwrap_or_else(|| format!("voice/voice-{}.wav", unix_ms()));
        let path = match self.capture_jail_for("capture_voice").resolve(&requested) {
            Ok(path) => path,
            Err(e) => return fail(e.to_string()),
        };
        // Held until the call returns, so no take starts while someone sings.
        let _take = match self.admit_voice_take() {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        let Some(input) = self.hub().input(role).filter(|i| i.is_open()) else {
            return fail(format!("the audio hub has no {} input open. Choose a microphone in Settings. Nothing was recorded.", role.name()));
        };
        let recording = match ps3300_audio::consent::Recording::agent_input(self.hub(), role, &input, "capture_voice") {
            Ok(permit) => permit,
            Err(e) => return fail(e),
        };
        let engine = self.engine().clone();
        let (device, channel) = (input.device.clone(), input.channel);
        let consent = recording.clone();
        let take = tokio::task::spawn_blocking(move || record_voice(&engine, input, seconds, countdown, &consent)).await;
        let (samples, sr, check) = match take {
            Ok(Ok(t)) => t,
            Ok(Err(e)) => return fail(e),
            Err(e) => return fail(format!("record task failed: {e}")),
        };
        let peak = ps3300_audio::hub::peak_dbfs(&samples);
        let render = p.render.unwrap_or(false);
        let target = path.clone();
        let work = tokio::task::spawn_blocking(move || -> Result<(VoiceAnalysis, Option<Result<ContentBlock, String>>), String> {
            wav::write_recording(&target, &samples, sr, &recording)?;
            let v = voice::analyze(&samples, sr);
            let pic = render.then(|| picture(&samples, sr, Some(&v), &[]));
            Ok((v, pic))
        })
        .await;
        let (v, pic) = match work {
            Ok(Ok(w)) => w,
            Ok(Err(e)) => return fail(e),
            Err(e) => return fail(format!("write task failed: {e}")),
        };
        let out = json!({
            "saved_wav": path.display().to_string(),
            "seconds": (v.duration_s * 100.0).round() / 100.0,
            "sample_rate": sr,
            "input": role.name(),
            "device": device,
            "input_channel": channel + 1,
            "peak_dbfs": r1(peak),
            "writing_check": check,
            "voice": voice_summary(&v),
            "next": "voice_to_patch, voice_to_trajectory or voice_to_gesture with wav = saved_wav",
        });
        if peak < SILENT_TAKE_DBFS {
            return fail(format!(
                "the take is silent (peak {peak:.0} dBFS): check the mic, its gain and the microphone permission for this \
                 app. It was saved anyway: {}",
                serde_json::to_string_pretty(&out).unwrap_or_default()
            ));
        }
        publish_trail(self.engine(), &v, &path.display().to_string());
        ok_with_picture(out, pic)
    }

    /// voice_to_patch's description in full, served under the guide's Tool details.
    pub(crate) const VOICE_TO_PATCH_DETAILS: &str = "Turn a voice take (a WAV, e.g. capture_voice's saved_wav) into a sparse patch with a reason per \
        field, through the laws measured on this unit: footage from the sung register, FINE from the take's tuning, cutoff \
        from the spectral centroid, resonators 1 to 3 from F1 to F3 (band laws with Q about 4; a closed-mouth hum sets no \
        formants), attack, sustain and release from the notes, MG1 rate and per-panel vibrato depth step from the sung \
        vibrato. mode articulation_only leaves the sound alone and carries vibrato and swell as play_midi_file \
        note_automation. Nothing is applied: pass patch to apply_semantic_patch. Ceilings: velocity is ignored by the \
        synth, MG1 is shared per panel (all keys vibrate together), formants are per panel (a chord shares one vowel).";

    #[tool(description = "Turn a voice take (a WAV, e.g. capture_voice's saved_wav) into a sparse patch with a reason per field, \
        through the laws measured on this unit: footage, FINE, cutoff, resonators 1 to 3 from F1 to F3, envelope, MG1 rate and \
        vibrato depth. mode articulation_only leaves the sound alone and carries vibrato and swell as play_midi_file \
        note_automation. Nothing is applied: pass patch to apply_semantic_patch. Ceilings: velocity is ignored by the synth, \
        MG1 is shared per panel, formants are per panel. Full rules: the guide's Tool details.",
        annotations(read_only_hint = true, open_world_hint = false))]
    async fn voice_to_patch(&self, params: Parameters<VoiceToPatchParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("voice_to_patch");
        let p = params.0;
        let panels = match panel_list(&p.panels) {
            Ok(v) => v,
            Err(e) => return fail(e),
        };
        let mode = p.mode.unwrap_or_default();
        let (x, sr, offset, v) = match analyse_take(&p.take).await {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        publish_trail(self.engine(), &v, &p.take.wav);
        if v.notes.is_empty() {
            return fail(format!("no notes in the take, so there is nothing to map: {}", v.warnings.join("; ")));
        }
        let live = self.engine().read(|s| s.semantic());
        let prop = voice_map::voice_to_patch(&v, &panels, mode, &live, p.track.unwrap_or(0));
        let mut bands = Vec::new();
        if let Some(first) = panels.first().and_then(|&i| prop.patch.panel(i)) {
            for (band, x) in [first.reso_1, first.reso_2, first.reso_3].into_iter().enumerate() {
                if let Some(x) = x {
                    bands.push((format!("RESO {}", band + 1), voice_map::reso_hz(band, x)));
                }
            }
        }
        let pic = p.take.render.unwrap_or(false).then(|| picture(&x, sr, Some(&v), &bands));
        let mut out = json!({
            "mode": mode,
            "patch": prop.patch,
            "rationale": prop.rationale,
            "warnings": prop.warnings,
            "voice": voice_summary(&v),
            "span_starts_at_s": offset,
            "ceilings": CEILINGS,
        });
        if mode == VoiceMode::ArticulationOnly {
            out["note_automation"] = json!(prop.note_automation);
            out["next"] = json!("apply patch with apply_semantic_patch, then pass note_automation to play_midi_file");
        } else {
            out["next"] = json!("apply_semantic_patch with this patch, then audition_chord or measure to hear and check it");
        }
        ok_with_picture(out, pic)
    }

    /// voice_to_trajectory's description in full, served under the guide's Tool details.
    pub(crate) const VOICE_TO_TRAJECTORY_DETAILS: &str = "Turn a sung line (a WAV, e.g. capture_voice's saved_wav) into a play_trajectory spec: each sung \
        note is a key on one panel (the footage picks the octave, keys fold into 48 to 96), and the pitch inside and \
        between notes rides that panel's lanes, sub-semitone moves on FINE (about 1.6 cents a step) and larger ones on \
        COARSE (about 0.11 semitone a step), so scoops, slides and vibrato come through. Harmony parts play the same \
        rhythm at fixed intervals on the other panels, bending with the melody by default, because COARSE and FINE move \
        a whole panel. Per-panel notes need multi-channel MIDI mode. play true starts it now. Ceilings: velocity is \
        ignored by the synth, MG1 is shared per panel, formants are per panel. play true needs control of the synth and \
        counts against the governor budget, as play_trajectory does.";

    #[tool(description = "Turn a sung line (a WAV, e.g. capture_voice's saved_wav) into a play_trajectory spec: each sung note \
        is a key on one panel, and the pitch inside and between notes rides that panel's FINE and \
        COARSE lanes, so scoops, slides and vibrato come through. Harmony parts play the same rhythm at fixed intervals on the \
        other panels. Per-panel notes need multi-channel MIDI mode. Ceilings: velocity is ignored by the synth, MG1 is shared \
        per panel, formants are per panel. play true starts it now, needs control of the synth and counts against the \
        governor budget. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    async fn voice_to_trajectory(&self, params: Parameters<VoiceToTrajectoryParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("voice_to_trajectory");
        let p = params.0;
        let melody = match p.panel.unwrap_or(1) {
            n @ 1..=3 => usize::from(n - 1),
            n => return fail(format!("panel {n} is not 1, 2 or 3")),
        };
        let mut harmony = Vec::new();
        for h in &p.harmony {
            if !(1..=3).contains(&h.panel) {
                return fail(format!("harmony panel {} is not 1, 2 or 3", h.panel));
            }
            let panel = usize::from(h.panel - 1);
            if panel == melody || harmony.iter().any(|x: &Harmony| x.panel == panel) {
                return fail(format!("harmony panel {} is already playing a part", h.panel));
            }
            if !(-24..=24).contains(&h.semitones) {
                return fail(format!("harmony semitones {} is outside -24 to 24", h.semitones));
            }
            harmony.push(Harmony { panel, semitones: h.semitones });
        }
        let multi = self.midi_mode().per_panel;
        let play = p.play.unwrap_or(false);
        if play && !multi {
            return fail(format!("voice_to_trajectory plays each part on its own {PANEL_NEEDS_MULTI_CHANNEL}"));
        }
        let (x, sr, offset, v) = match analyse_take(&p.take).await {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        publish_trail(self.engine(), &v, &p.take.wav);
        let live = self.engine().read(|s| s.semantic());
        let name = p.name.clone().unwrap_or_else(|| "Voice line".into());
        let (spec, summary) = match voice_map::voice_to_trajectory(&v, melody, &harmony, p.bend_harmony.unwrap_or(true), &live, &name) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        let pic = p.take.render.unwrap_or(false).then(|| picture(&x, sr, Some(&v), &[]));
        let mut out = json!({
            "line": summary,
            "voice": voice_summary(&v),
            "span_starts_at_s": offset,
            "ceilings": CEILINGS,
        });
        if !multi {
            out["mode_warning"] = json!(format!("each part sits on its own {PANEL_NEEDS_MULTI_CHANNEL}"));
        }
        if play {
            let length = match self.check_trajectory(&spec) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            let charge = match self.admit(Use::Play(length)) {
                Ok(a) => self.charge_for(a),
                Err(e) => return fail(e),
            };
            match self.start_trajectory_json(&spec, "Sung line from a voice take", GuardPolicy::EXPLORATION) {
                Ok(started) => out["started"] = started,
                Err(e) => return fail(e),
            }
            charge.started();
        } else {
            out["next"] = json!("play_trajectory with trajectory, or call again with play true");
        }
        out["trajectory"] = json!(spec);
        ok_with_picture(out, pic)
    }

    /// voice_to_gesture's description in full, served under the guide's Tool details.
    pub(crate) const VOICE_TO_GESTURE_DETAILS: &str = "Turn a vocal gesture (\"vvvwooOOM\", a WAV such as capture_voice's saved_wav) into a \
        play_trajectory spec that holds one key: loudness drives the mixer volume of each chosen panel (measured mixer law, \
        extrapolated below 0.35 and said so), F1 to F3 drive resonators 1 to 3 (band laws), the spectral centroid drives \
        the cutoff. Every lane is thinned on its own and every keyframe sets every lane, so each ramp has both ends. play \
        true starts it now. Ceilings: velocity is ignored by the synth (loudness is the mixer lane), MG1 is shared per \
        panel, formants are per panel (all keys share the vowel). play true needs control of the synth and counts \
        against the governor budget, as play_trajectory does. save_expression also keeps how the take moves under a name: \
        when it was struck, its level against its loudest moment, its brightness against its own middle, its pitch from its \
        first note and how fast it dies away. No sound is kept, and a name in use is refused, in capitals or not. run_policy \
        with gesture {expression: that name} plays it on \
        any sound, from a key; the result's expression has the call ready. With say_from_a_key the WAV is speech, up to 4 s of \
        it, and nothing is sent to the synth or played. It is planned as a sentence and kept as the phrase {name}, with says \
        for the person who chooses one. That takes seconds, so the call answers with a job_id at once: poll get_job, whose \
        live gives doing and done and whose result gives kept, seconds, home_key and the run_policy call to make. cancel_job \
        ends it with no panic, and nothing is kept. One sentence is learned at a time, whoever asked. The job plays nothing, \
        so other jobs, takes and policies run beside it. With play_from_a_key the WAV is any sound of 0.05 to 4 s, \
        and nothing is sent to the synth. It is heard for its attack, body, regular movement and release, and fitted \
        three ways: struck (its strongest partials, one a panel, each with its own fall), breathed (noise on CENTER and \
        RIGHT through moving resonators, over a low hum on LEFT where there is one) and voiced (one pitch on LEFT and \
        CENTER with moving resonators and cutoff). still is Find a Sound's one steady spectrum, to compare. Each is kept \
        as a phrase, NAME struck and so on, which run_policy plays as policy {name, phrase: {name: \"NAME struck\"}}. \
        A held key goes round the body and the lift goes on to the release; a sound that dies away by itself rings to its \
        end. home_key plays the recording's own pitch; still is not tuned and has none. predicted_error_db is worked out \
        from this unit's measured levels: rms over 19 bands every 10 ms, floored 40 dB under the loudest. A name already \
        taken is refused. texture also keeps \
        NAME woven, one sound of two: LEFT and CENTER strike the sound's two strongest pitches and then both stand 14 dB under \
        the louder one's strike, and RIGHT plays the texture's noise, 10 dB under the strike at its loudest, round and round \
        until the lift plays its release. The strike plays out however short the press. Another key moves the pitches and leaves \
        the noise. A key pressed over a held one moves the pitches and does not strike: let go first to strike again. If NAME \
        struck is kept already from this same recording, that one is woven and only NAME woven is added. This one policy strikes \
        it and hums the pitches while the breath goes on: {name: \"NAME\", phrase: {name: \"NAME woven\"}, gesture: {expression: \
        \"Rising hum\", lanes: [\"pitch\"]}}. For the player's own hum put the name save_expression gave it there. A line is \
        followed for about 7 semitones from its first note.";

    #[tool(description = "Turn a vocal gesture (\"vvvwooOOM\", a WAV such as capture_voice's saved_wav) into a play_trajectory \
        spec that holds one key, keep how it moved to play on any sound (save_expression), or make a short sound \
        (play_from_a_key) or speech (say_from_a_key) playable from the keys. In the spec loudness drives each chosen panel's \
        mixer volume, F1 to F3 resonators 1 to 3, the centroid the cutoff. play true starts it now, needs control and counts \
        against the governor budget. Ceilings: velocity is ignored by the synth, MG1 is shared per panel, formants are per \
        panel. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false))]
    pub(crate) async fn voice_to_gesture(&self, params: Parameters<VoiceToGestureParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("voice_to_gesture");
        let p = params.0;
        if p.play_from_a_key.is_some() || p.say_from_a_key.is_some() {
            // Taken apart by name, so an option added later does not compile until it is looked at here.
            let VoiceToGestureParams { take, panels, key, max_volume, play, name, save_expression, play_from_a_key, say_from_a_key } = &p;
            let words = [name, save_expression].iter().any(|w| w.is_some());
            let more = panels.is_some() || key.is_some() || max_volume.is_some() || play.is_some() || words || take.render.is_some();
            return match (play_from_a_key, say_from_a_key) {
                (Some(want), None) if !more => self.keep_played_sound(take, want).await,
                (None, Some(want)) if !more => self.learn_from_wav(take, want).await,
                (Some(_), _) => fail("play_from_a_key goes with wav, wav_channel, from_s and to_s only: leave out the rest"),
                _ => fail("say_from_a_key goes with wav, wav_channel, from_s and to_s only: leave out the rest"),
            };
        }
        let panels = match panel_list(&p.panels) {
            Ok(v) => v,
            Err(e) => return fail(e),
        };
        if let Some(k) = p.key
            && !(48..=96).contains(&k)
        {
            return fail(format!("key {k} is outside 48 to 96"));
        }
        let max_volume = p.max_volume.unwrap_or(0.8);
        if !(0.35..=0.95).contains(&max_volume) {
            return fail(format!("max_volume {max_volume} is outside 0.35 to 0.95, the measured mixer range"));
        }
        let multi = self.midi_mode().per_panel;
        let play = p.play.unwrap_or(false);
        if play && panels.len() < 3 && !multi {
            return fail(format!("a gesture on fewer than three panels holds its key on each one; that {PANEL_NEEDS_MULTI_CHANNEL}"));
        }
        let (x, sr, offset, v) = match analyse_take(&p.take).await {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        publish_trail(self.engine(), &v, &p.take.wav);
        let name = p.name.clone().unwrap_or_else(|| "Voice gesture".into());
        let live = self.engine().read(|s| s.semantic());
        let (spec, summary) = match voice_map::voice_to_gesture(&v, &panels, p.key, max_volume, &live, &name) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        // Before anything is kept, so that a play that is refused keeps nothing.
        let charge = if play {
            match self.check_trajectory(&spec).and_then(|length| self.admit(Use::Play(length))) {
                Ok(a) => Some(self.charge_for(a)),
                Err(e) => return fail(e),
            }
        } else {
            None
        };
        let take = || ps3300_audio::wav::file_source(std::path::Path::new(&p.take.wav));
        let kept = match p.save_expression.as_ref().map(|name| self.keep_expression(name, take(), &v)).transpose() {
            Ok(kept) => kept,
            Err(e) => {
                tracing::warn!("voice_to_gesture refused: save_expression: {e}");
                return fail(format!("save_expression: {e}. Nothing was kept or played"));
            }
        };
        if let Some(name) = &p.save_expression {
            self.movement_came_from(name.trim(), p.take.wav.as_ref());
        }
        let pic = p.take.render.unwrap_or(false).then(|| picture(&x, sr, Some(&v), &[]));
        let mut out = json!({
            "gesture": summary,
            "voice": voice_summary(&v),
            "span_starts_at_s": offset,
            "ceilings": CEILINGS,
        });
        if let Some(kept) = kept {
            out["expression"] = kept;
        }
        if let Some(charge) = charge {
            match self.start_trajectory_json(&spec, "Gesture from a voice take", GuardPolicy::EXPLORATION) {
                Ok(started) => out["started"] = started,
                Err(e) => return fail(match p.save_expression {
                    Some(name) => format!("{e}. The expression {} was kept", name.trim()),
                    None => e,
                }),
            }
            charge.started();
        } else {
            out["next"] = json!("play_trajectory with trajectory, or call again with play true");
        }
        out["trajectory"] = json!(spec);
        ok_with_picture(out, pic)
    }
}

/// A spectrogram block for capture_last, which saves a take without analysing it.
pub(crate) fn take_picture(x: &[f32], sr: u32) -> Result<ContentBlock, String> {
    picture(x, sr, None, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governor::Limits;
    use crate::server::NoteAutomation;
    use ps3300_audio::AudioHub;
    use ps3300_audio::voice::synthetic::{AH, EE, hum, voice, vowel};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::save_jail::SaveJail;
    use ps3300_core::trajectory::{NoteAction, TrajectorySpec};
    use ps3300_midi::EngineConfig;
    use std::f32::consts::PI;
    use std::sync::atomic::{AtomicBool, Ordering};

    const SR: u32 = 16_000;

    struct Rig {
        server: Ps3300McpServer,
        dir: PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn rig(name: &str, hub: Arc<AudioHub>) -> Rig {
        rig_in(name, hub, true)
    }

    fn rig_in(name: &str, hub: Arc<AudioHub>, multi_channel: bool) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("voice-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        let layout = ps3300_midi::WireLayout { global_channel: 0, multi_channel };
        let engine = Engine::start(EngineConfig { midi_enabled: false, layout, ..Default::default() });
        let server = Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.join("presets")), hub)
            .with_capture_jail(SaveJail::new("capture_voice", Some(dir.join("recordings")), vec![]).require_extension("wav"));
        Rig { server, dir }
    }

    fn write(dir: &std::path::Path, name: &str, x: &[f32]) -> String {
        let p = dir.join(name);
        wav::write_mono(&p, x, SR).unwrap();
        p.display().to_string()
    }

    fn text(r: &CallToolResult) -> String {
        serde_json::to_value(r).unwrap()["content"][0]["text"].as_str().unwrap_or_default().to_string()
    }

    fn body(r: &CallToolResult) -> Value {
        assert_ne!(r.is_error, Some(true), "{}", text(r));
        serde_json::from_str(&text(r)).unwrap()
    }

    /// Width and height from a PNG's IHDR.
    fn png_size(block: &ContentBlock) -> (u32, u32) {
        let img = block.as_image().expect("an image block");
        assert_eq!(img.mime_type, "image/png");
        let bytes = base64::engine::general_purpose::STANDARD.decode(&img.data).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        (u32::from_be_bytes(bytes[16..20].try_into().unwrap()), u32::from_be_bytes(bytes[20..24].try_into().unwrap()))
    }

    /// Feed `x` into `w` at the nominal rate, looping, until `stop`.
    fn feed(mut w: ps3300_audio::hub::Writer, x: Vec<f32>, stop: Arc<AtomicBool>) {
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut pushed = 0usize;
            while !stop.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as usize;
                while pushed < due {
                    let i = pushed % x.len();
                    let n = 160.min(x.len() - i);
                    w.push(&x[i..i + n]);
                    pushed += n;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
    }

    #[tokio::test]
    async fn capture_voice_rejects_a_late_microphone_alias() {
        let hub = Arc::new(AudioHub::new());
        let (input, w) = HubInput::synthetic("interface", 0, SR);
        hub.insert(Role::Synth, input);
        let r = rig("late-alias", hub.clone());
        let p = serde_json::from_value(json!({"input":"synth", "seconds":0.5, "countdown_s":0, "save_wav":"alias.wav"})).unwrap();
        let take = r.server.capture_voice(Parameters(p));
        tokio::pin!(take);
        // Poll through admission while the synth is clean. Withhold the first
        // buffer until the window chooses that same channel as the mic.
        tokio::select! {
            biased;
            _ = &mut take => panic!("take ended before any samples arrived"),
            () = std::future::ready(()) => {}
        }
        let (mic, _writer) = HubInput::synthetic("interface", 0, SR);
        hub.insert(Role::Mic, mic);
        let stop = Arc::new(AtomicBool::new(false));
        feed(w, vec![0.1; 160], stop.clone());
        let result = take.await.unwrap();
        stop.store(true, Ordering::SeqCst);
        assert_eq!(result.is_error, Some(true));
        assert!(text(&result).contains("microphone"), "{}", text(&result));
        assert!(!r.dir.join("recordings/alias.wav").exists());
    }

    #[tokio::test]
    async fn microphone_permission_precedes_capture_voice() {
        let hub = Arc::new(AudioHub::new());
        let (input, w) = HubInput::synthetic("Test Mic", 0, SR);
        hub.insert(Role::Mic, input);
        let stop = Arc::new(AtomicBool::new(false));
        feed(w, vowel(SR, 3.0, 50.0, &AH), stop.clone());
        let r = rig("deny-live", hub);
        let p = serde_json::from_value(json!({"seconds": 0.5, "countdown_s": 0, "save_wav": "denied.wav"})).unwrap();
        let out = r.server.capture_voice(Parameters(p)).await.unwrap();
        stop.store(true, Ordering::SeqCst);
        assert!(out.is_error == Some(true) && text(&out).contains("permission"), "{}", text(&out));
        assert!(!r.dir.join("recordings/denied.wav").exists());
    }

    #[tokio::test]
    async fn capture_voice_records_a_live_mic_through_the_jail_and_reads_it() {
        let hub = Arc::new(AudioHub::new());
        let (input, w) = HubInput::synthetic("Test Mic", 0, SR);
        hub.insert(Role::Mic, input);
        let stop = Arc::new(AtomicBool::new(false));
        feed(w, vowel(SR, 3.0, 50.0, &AH), stop.clone());
        hub.agent_record_mic.set_from_window(true);
        let r = rig("capture", hub);
        let params: CaptureVoiceParams =
            serde_json::from_value(json!({"seconds": 1.0, "countdown_s": 0, "save_wav": "takes/ah.wav", "render": true})).unwrap();
        let res = r.server.capture_voice(Parameters(params)).await.unwrap();
        stop.store(true, Ordering::SeqCst);
        let v = body(&res);
        let saved = r.dir.join("recordings/takes/ah.wav").canonicalize().unwrap();
        assert_eq!(v["saved_wav"], saved.display().to_string());
        let (got, sr) = wav::read_mono(&saved, None).unwrap();
        assert_eq!((sr, got.len()), (SR, SR as usize), "one second from SING NOW");
        assert!(v["writing_check"]["samples_at_sing_now"].as_u64().unwrap() > v["writing_check"]["samples_when_started"].as_u64().unwrap());
        assert_eq!(v["voice"]["notes"][0]["sung"], "D3", "{v}");
        assert!(v["voice"]["timbre"]["formants"]["f1_hz"].as_f64().is_some(), "{v}");
        assert_eq!(png_size(&res.content[1]), (640, 256));
        assert_eq!(r.server.engine().read(|s| s.assistant_banner.patch_name.clone()), "VOICE TAKE DONE");
        let trail = r.server.engine().read(|s| s.voice_trail.clone()).expect("the take reaches the vowel chart");
        assert_eq!(trail.source, "ah.wav");
        assert!(!trail.points.is_empty());
    }

    #[tokio::test]
    async fn capture_voice_refuses_an_input_that_stops_writing_before_sing_now() {
        let hub = Arc::new(AudioHub::new());
        let (input, mut w) = HubInput::synthetic("Stuck Mic", 0, SR);
        hub.insert(Role::Mic, input);
        // One buffer after the recorder starts, then nothing: the recorder starts, but never writes again.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            w.push(&[0.1; 160]);
            std::thread::sleep(Duration::from_secs(5));
            drop(w);
        });
        hub.agent_record_mic.set_from_window(true);
        let r = rig("stuck", hub);
        let params: CaptureVoiceParams = serde_json::from_value(json!({"seconds": 0.5, "countdown_s": 0, "save_wav": "stuck.wav"})).unwrap();
        let res = r.server.capture_voice(Parameters(params)).await.unwrap();
        assert_eq!(res.is_error, Some(true), "{}", text(&res));
        assert!(text(&res).contains("is not writing"), "{}", text(&res));
        assert!(!r.dir.join("recordings/stuck.wav").exists(), "nothing was saved");
        assert_eq!(r.server.engine().read(|s| s.assistant_banner.patch_name.clone()), "VOICE TAKE STOPPED", "SING NOW never shown last");
    }

    #[tokio::test]
    async fn capture_voice_refuses_an_input_that_never_writes_within_the_writing_timeout() {
        let hub = Arc::new(AudioHub::new());
        let (input, _w) = HubInput::synthetic("Silent Mic", 0, SR);
        hub.insert(Role::Mic, input);
        hub.agent_record_mic.set_from_window(true);
        let r = rig("silent", hub);
        let params: CaptureVoiceParams = serde_json::from_value(json!({"seconds": 0.5, "countdown_s": 0, "save_wav": "silent.wav"})).unwrap();
        let t0 = Instant::now();
        let res = r.server.capture_voice(Parameters(params)).await.unwrap();
        let took = t0.elapsed();
        assert_eq!(res.is_error, Some(true), "{}", text(&res));
        assert!(text(&res).contains("is not writing"), "{}", text(&res));
        assert!(took < WRITING_TIMEOUT + Duration::from_millis(500), "refused after {took:?}, not the 3 s open timeout");
        assert_eq!(r.server.engine().read(|s| s.assistant_banner.patch_name.clone()), "VOICE TAKE STOPPED");
        assert!(!r.dir.join("recordings/silent.wav").exists());
    }

    #[tokio::test]
    async fn capture_voice_refuses_bad_arguments_before_recording() {
        let r = rig("bad", Arc::new(AudioHub::new()));
        for (bad, why) in [
            (json!({"seconds": 0.1}), "outside 0.5 to 30"),
            (json!({"countdown_s": 9}), "outside 0 to 5"),
            (json!({"input": "left"}), "not \"mic\""),
            (json!({"save_wav": "../x.wav"}), "\"..\""),
            (json!({"seconds": 1.0}), "no mic input open"),
            (json!({"seconds": 1.0}), "Choose a microphone in Settings"),
        ] {
            let res = r.server.capture_voice(Parameters(serde_json::from_value(bad.clone()).unwrap())).await.unwrap();
            assert!(res.is_error == Some(true) && text(&res).contains(why), "{bad}: {}", text(&res));
        }
    }

    #[tokio::test]
    async fn voice_to_patch_maps_a_vowel_with_a_reason_for_every_field() {
        let r = rig("patch", Arc::new(AudioHub::new()));
        // A D3 "ah" with 5.5 Hz vibrato at +/-25 cents, fading out at the end.
        let x = voice(
            SR,
            2.0,
            |t| Some(50.0 + 0.25 * (2.0 * PI * 5.5 * t).sin()),
            |t| if t < 1.6 { (t / 0.05).min(1.0) } else { (1.0 - (t - 1.6) / 0.3).max(0.0) },
            |_| AH.to_vec(),
            None,
        );
        let wav = write(&r.dir, "ah.wav", &x);
        let params: VoiceToPatchParams = serde_json::from_value(json!({"wav": wav, "panels": [1, 3], "render": true})).unwrap();
        let res = r.server.voice_to_patch(Parameters(params)).await.unwrap();
        let v = body(&res);
        let patch = &v["patch"];
        let mut set = Vec::new();
        for (panel, fields) in patch.as_object().unwrap() {
            for field in fields.as_object().unwrap().keys() {
                set.push(format!("{panel}.{field}"));
            }
        }
        let mut why: Vec<String> = v["rationale"].as_object().unwrap().keys().cloned().collect();
        set.sort();
        why.sort();
        assert_eq!(set, why, "a reason for every field and no reason without a field");
        assert!(patch.get("panel_2").is_none(), "only the panels asked");
        for p in ["panel_1", "panel_3"] {
            let reso_1 = patch[p]["reso_1"].as_f64().unwrap() as f32;
            let reso_2 = patch[p]["reso_2"].as_f64().unwrap() as f32;
            let f1 = voice_map::reso_hz(0, reso_1);
            let f2 = voice_map::reso_hz(1, reso_2);
            assert!((f1 - 730.0).abs() < 730.0 * 0.12, "{p}: RESO 1 at {f1} Hz for F1 730");
            assert!((f2 - 1090.0).abs() < 1090.0 * 0.12, "{p}: RESO 2 at {f2} Hz for F2 1090");
            assert_eq!(patch[p]["sg_waveform"], "sawtooth");
            assert_eq!(patch[p]["scale"], "ft16", "D3 is played on key 74 (D5), two octaves up, near the keyboard's middle");
            assert_eq!(patch[p]["sg_mod_on"], true);
            let rate = patch[p]["mg1_freq"].as_f64().unwrap();
            assert!(rate > 0.4 && rate < 0.46, "5.5 Hz on the MG1 law: {rate}");
        }
        assert_eq!(patch["panel_1"]["sg_mod_mg1"].as_f64().map(|x| (x * 127.0).round()), Some(2.0), "LEFT step 2 is +/-28");
        assert_eq!(patch["panel_3"]["sg_mod_mg1"].as_f64().map(|x| (x * 127.0).round()), Some(2.0), "RIGHT step 2 is +/-12");
        assert_eq!(v["ceilings"].as_array().unwrap().len(), 3);
        assert_eq!(png_size(&res.content[1]), (640, 256));
        // apply_semantic_patch reads it field for field: nothing is dropped on the way in.
        let typed: ps3300_core::PartialSemanticPatch = serde_json::from_value(patch.clone()).unwrap();
        assert_eq!(&serde_json::to_value(&typed).unwrap(), patch);
    }

    #[tokio::test]
    async fn a_hum_sets_no_resonators_and_says_why() {
        let r = rig("hum", Arc::new(AudioHub::new()));
        let wav = write(&r.dir, "hum.wav", &hum(SR, 1.5, 50.0));
        let res = r.server.voice_to_patch(Parameters(serde_json::from_value(json!({"wav": wav})).unwrap())).await.unwrap();
        let v = body(&res);
        for p in ["panel_1", "panel_2", "panel_3"] {
            assert_eq!(v["patch"][p]["reso_intensity"], 0.0);
            assert!(v["patch"][p].get("reso_1").is_none());
            assert_eq!(v["patch"][p]["sg_waveform"], "triangle");
        }
        assert!(v["rationale"]["panel_1.reso_intensity"].as_str().unwrap().contains("closed-mouth hum"), "{v}");
        let trail = r.server.engine().read(|s| s.voice_trail.clone()).expect("the vowel chart hears about a hum too");
        assert!(trail.points.is_empty() && trail.formants.is_none() && trail.source == "hum.wav", "{trail:?}");
    }

    /// Each voice tool hands its take's F1/F2 path to the GUI's vowel chart, replacing the last.
    #[tokio::test]
    async fn the_voice_tools_hand_the_vowel_path_to_the_gui() {
        let r = rig("trail", Arc::new(AudioHub::new()));
        assert!(r.server.engine().read(|s| s.voice_trail.is_none()));
        let median = |v: Vec<f32>| {
            let mut v = v;
            v.sort_by(f32::total_cmp);
            v[v.len() / 2]
        };
        for (name, formants, tool) in [("ah.wav", AH, 0), ("ee.wav", EE, 1), ("ah2.wav", AH, 2)] {
            let wav = write(&r.dir, name, &vowel(SR, 1.2, 50.0, &formants));
            let take = json!({"wav": wav});
            let res = match tool {
                0 => r.server.voice_to_patch(Parameters(serde_json::from_value(take).unwrap())).await.unwrap(),
                1 => r.server.voice_to_gesture(Parameters(serde_json::from_value(take).unwrap())).await.unwrap(),
                _ => r.server.voice_to_trajectory(Parameters(serde_json::from_value(take).unwrap())).await.unwrap(),
            };
            let _ = body(&res);
            let trail = r.server.engine().read(|s| s.voice_trail.clone()).unwrap();
            assert_eq!(trail.source, name);
            assert!(trail.points.len() > 50, "{name}: {} points", trail.points.len());
            let f1 = median(trail.points.iter().map(|p| p.1).collect());
            let f2 = median(trail.points.iter().map(|p| p.2).collect());
            assert!((f1 / formants[0].0 - 1.0).abs() < 0.15, "{name}: F1 {f1}");
            assert!((f2 / formants[1].0 - 1.0).abs() < 0.15, "{name}: F2 {f2}");
        }
    }

    #[tokio::test]
    async fn articulation_only_carries_delayed_vibrato_and_swell_as_note_automation() {
        let r = rig("artic", Arc::new(AudioHub::new()));
        // Two 1.2 s notes, each swelling in over 150 ms, vibrato from 400 ms in.
        let line = |t: f32| {
            let local = t % 1.3;
            if local > 1.2 {
                return None;
            }
            let depth = if local < 0.4 { 0.0 } else { 0.3 };
            Some(if t < 1.3 { 55.0 } else { 57.0 } + depth * (2.0 * PI * 5.5 * (local - 0.4)).sin())
        };
        let x = voice(SR, 2.6, line, |t| ((t % 1.3) / 0.15).min(1.0), |_| EE.to_vec(), None);
        let wav = write(&r.dir, "artic.wav", &x);
        let params: VoiceToPatchParams =
            serde_json::from_value(json!({"wav": wav, "mode": "articulation_only", "panels": [2], "track": 4})).unwrap();
        let v = body(&r.server.voice_to_patch(Parameters(params)).await.unwrap());
        let patch = &v["patch"]["panel_2"];
        assert!(patch.get("reso_1").is_none() && patch.get("cutoff").is_none(), "the sound is left alone: {patch}");
        assert_eq!(patch["sg_mod_on"], true);
        let autos = v["note_automation"].as_array().unwrap();
        assert_eq!(autos.len(), 1);
        let a: NoteAutomation = serde_json::from_value(autos[0].clone()).expect("play_midi_file accepts it");
        assert_eq!((a.track, a.panel), (4, Some(2)));
        assert_eq!(a.at_onset.as_ref().and_then(|p| p.sg_mod_mg1), Some(0.0));
        assert!(a.at_onset.as_ref().and_then(|p| p.em_attack).is_some(), "the swell rides at_onset");
        let after = a.after_ms.unwrap();
        assert!((250..=550).contains(&after), "vibrato onset {after} ms against 400");
        assert_eq!(a.delayed.as_ref().and_then(|p| p.sg_mod_mg1).map(|x| (x * 127.0).round()), Some(3.0), "CENTER needs step 3");
    }

    #[tokio::test]
    async fn voice_to_trajectory_puts_notes_on_keys_and_the_rest_on_fine_and_coarse() {
        let r = rig("traj", Arc::new(AudioHub::new()));
        // A3, then C4 25 cents sharp, a breath, then D4 scooped into from three semitones under.
        let line = |t: f32| match t {
            t if t < 0.6 => Some(57.0),
            t if t < 1.2 => Some(60.25),
            t if t < 1.35 => None,
            t if t < 1.45 => Some(59.0 + (t - 1.35) / 0.1 * 3.0),
            _ => Some(62.0),
        };
        let x = voice(SR, 2.0, line, |t| (t / 0.03).min(1.0) * (1.0 - ((t - 1.9) / 0.1).clamp(0.0, 1.0)), |_| AH.to_vec(), None);
        let wav = write(&r.dir, "line.wav", &x);
        let params: VoiceToTrajectoryParams =
            serde_json::from_value(json!({"wav": wav, "panel": 1, "harmony": [{"panel": 2, "semitones": -5}]})).unwrap();
        let v = body(&r.server.voice_to_trajectory(Parameters(params)).await.unwrap());
        let spec: TrajectorySpec = serde_json::from_value(v["trajectory"].clone()).expect("play_trajectory accepts it");
        let holds: Vec<(u8, Option<u8>)> =
            spec.audition_notes.iter().filter(|e| e.action == NoteAction::Hold).map(|e| (e.notes[0], e.panel)).collect();
        // The line's median is C4 a quarter tone sharp: an octave up (8') puts it nearest the keyboard's middle.
        assert_eq!(holds.iter().filter(|h| h.1 == Some(1)).map(|h| h.0).collect::<Vec<_>>(), [69, 72, 74], "{holds:?}");
        assert_eq!(holds.iter().filter(|h| h.1 == Some(2)).map(|h| h.0).collect::<Vec<_>>(), [64, 67, 69]);
        assert_eq!(v["line"]["footage"], "8'");
        // Every keyframe sets FINE and COARSE on both panels.
        for k in &spec.keyframes {
            for p in [0, 1] {
                let panel = k.patch_target.panel(p).unwrap_or_else(|| panic!("panel {p} missing at {}", k.time_norm));
                assert!(panel.fine_cents.is_some() && panel.coarse_semitones.is_some(), "lane missing at {}", k.time_norm);
            }
        }
        // Inside the C4: about +25 cents on FINE, COARSE still. At the D4's start: COARSE below zero.
        let at = |s: f32| {
            let t = (s - v["line"]["take_offset_s"].as_f64().unwrap() as f32) * 1000.0 / spec.duration_ms as f32;
            spec.keyframes.iter().min_by(|a, b| (a.time_norm - t).abs().total_cmp(&(b.time_norm - t).abs())).unwrap()
        };
        let c4 = at(0.9).patch_target.panel(0).unwrap();
        assert!((c4.fine_cents.unwrap() - 25.0).abs() < 6.0 && c4.coarse_semitones == Some(0.0), "{c4:?}");
        let coarse_in_scoop = spec
            .keyframes
            .iter()
            .filter_map(|k| k.patch_target.panel(0).and_then(|p| p.coarse_semitones))
            .fold(0.0f32, f32::min);
        assert!(coarse_in_scoop < -1.0, "the scoop from a tone under rides COARSE: {coarse_in_scoop}");
    }

    #[tokio::test]
    async fn voice_to_trajectory_refuses_a_clash_and_single_channel_play() {
        let r = rig("traj-bad", Arc::new(AudioHub::new()));
        let wav = write(&r.dir, "a.wav", &vowel(SR, 0.8, 57.0, &AH));
        for (bad, why) in [
            (json!({"wav": wav, "harmony": [{"panel": 1, "semitones": 3}]}), "already playing"),
            (json!({"wav": wav, "panel": 4}), "not 1, 2 or 3"),
            (json!({"wav": "/nonexistent/x.wav"}), "x.wav"),
        ] {
            let res = r.server.voice_to_trajectory(Parameters(serde_json::from_value(bad.clone()).unwrap())).await.unwrap();
            assert!(res.is_error == Some(true) && text(&res).contains(why), "{bad}: {}", text(&res));
        }
        // In multi-channel mode play starts it; stop it again.
        let v = body(&r.server.voice_to_trajectory(Parameters(serde_json::from_value(json!({"wav": wav, "play": true})).unwrap())).await.unwrap());
        assert_eq!(v["started"]["playing"], "Voice line", "{v}");
        assert!(r.server.engine().status().trajectory.is_some());
        r.server.engine().stop_and_panic();

        let single = rig_in("traj-single", Arc::new(AudioHub::new()), false);
        let wav = write(&single.dir, "a.wav", &vowel(SR, 0.8, 57.0, &AH));
        let res = single.server.voice_to_trajectory(Parameters(serde_json::from_value(json!({"wav": wav, "play": true})).unwrap())).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("multi-channel"), "{}", text(&res));
        assert!(single.server.engine().status().trajectory.is_none(), "nothing started");
        let built = body(&single.server.voice_to_trajectory(Parameters(serde_json::from_value(json!({"wav": wav})).unwrap())).await.unwrap());
        assert!(built["mode_warning"].as_str().unwrap().contains("multi-channel"), "building still works and says why it cannot play");
    }

    /// play true plays the synth, so it needs the lease like play_trajectory: refused by the
    /// holder's name while another session has control, with nothing started; building the spec
    /// without playing still works.
    #[tokio::test]
    async fn voice_tools_that_play_are_refused_while_another_session_has_control() {
        let r = rig("lease", Arc::new(AudioHub::new()));
        let line = write(&r.dir, "a.wav", &vowel(SR, 0.8, 57.0, &AH));
        let gesture = write(&r.dir, "g.wav", &voice(SR, 1.0, |_| Some(52.0), |_| 0.8, |_| AH.to_vec(), None));
        let holder = ps3300_midi::Claimant { id: 9_999_001, label: "MCP session 9999001 (other)".into() };
        r.server.engine().claim_control(&holder, true, Duration::ZERO).unwrap();

        let res = r.server.voice_to_trajectory(Parameters(serde_json::from_value(json!({"wav": line, "play": true})).unwrap())).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("(other)"), "{}", text(&res));
        let res = r.server.voice_to_gesture(Parameters(serde_json::from_value(json!({"wav": gesture, "play": true})).unwrap())).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("(other)"), "{}", text(&res));
        assert!(r.server.engine().status().trajectory.is_none(), "nothing started");

        let built = body(&r.server.voice_to_trajectory(Parameters(serde_json::from_value(json!({"wav": line})).unwrap())).await.unwrap());
        assert!(built["trajectory"].is_object(), "building needs no control");

        r.server.engine().release_control(holder.id);
        let v = body(&r.server.voice_to_gesture(Parameters(serde_json::from_value(json!({"wav": gesture, "play": true})).unwrap())).await.unwrap());
        assert_eq!(v["started"]["playing"], "Voice gesture", "{v}");
        r.server.engine().stop_and_panic();
    }

    /// play true is a take: it is charged to the governor as play_trajectory is, and refused with
    /// nothing started once the budget is spent.
    #[tokio::test]
    async fn voice_tools_that_play_are_charged_to_the_governor() {
        let r = rig("governor", Arc::new(AudioHub::new()));
        let s = r.server.clone().with_governor(Limits { takes: 2, take_window: Duration::from_secs(600), ..Limits::default() });
        let line = write(&r.dir, "a.wav", &vowel(SR, 0.8, 57.0, &AH));
        let gesture = write(&r.dir, "g.wav", &voice(SR, 1.0, |_| Some(52.0), |_| 0.8, |_| AH.to_vec(), None));
        let play = |wav: &str| -> Parameters<VoiceToTrajectoryParams> { Parameters(serde_json::from_value(json!({"wav": wav, "play": true})).unwrap()) };
        let play_g = |wav: &str| -> Parameters<VoiceToGestureParams> { Parameters(serde_json::from_value(json!({"wav": wav, "play": true})).unwrap()) };

        let v = body(&s.voice_to_trajectory(play(&line)).await.unwrap());
        let first_ms = v["started"]["duration_ms"].as_u64().unwrap();
        assert_eq!(s.budget().takes_used, 1, "voice_to_trajectory is a take");
        s.engine().stop_and_panic();
        let v = body(&s.voice_to_gesture(play_g(&gesture)).await.unwrap());
        let both_ms = first_ms + v["started"]["duration_ms"].as_u64().unwrap();
        assert_eq!(s.budget().takes_used, 2, "voice_to_gesture is a take");
        assert_eq!(s.budget().sound_used_s, both_ms.div_ceil(1000), "charged for the sound of both");
        s.engine().stop_and_panic();

        let res = s.voice_to_trajectory(play(&line)).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("governor allows 2 takes"), "{}", text(&res));
        let res = s.voice_to_gesture(play_g(&gesture)).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("governor allows 2 takes"), "{}", text(&res));
        assert!(s.engine().status().trajectory.is_none(), "nothing started");
    }

    /// While a take records, the window shows MEASURING and asks for hands off; while another
    /// session has control, the banner shows its sound. The voice tools leave the strip's tool
    /// name alone during a take, and capture_voice, which asks someone to sing, is refused then
    /// with the banner untouched. While capture_voice records, no other take starts.
    #[tokio::test]
    async fn the_voice_tools_leave_a_running_take_and_another_sessions_banner_alone() {
        let hub = Arc::new(AudioHub::new());
        let (input, w) = HubInput::synthetic("Test Mic", 0, SR);
        hub.insert(Role::Mic, input);
        let stop = Arc::new(AtomicBool::new(false));
        feed(w, vowel(SR, 3.0, 50.0, &AH), stop.clone());
        let r = rig("busy", hub);
        let s = r.server.clone();
        let other = s.new_session();
        let shown = || s.engine().read(|st| (st.assistant_banner.last_tool.clone(), st.assistant_banner.patch_name.clone()));
        let take = |seconds: f32| -> Parameters<CaptureVoiceParams> {
            Parameters(serde_json::from_value(json!({"seconds": seconds, "countdown_s": 0, "save_wav": "busy.wav"})).unwrap())
        };
        let wav = write(&r.dir, "a.wav", &vowel(SR, 0.8, 57.0, &AH));
        let file = |wav: &str| json!({"wav": wav});
        s.engine().write(|st| st.assistant_banner.patch_name = "Soft Poly Keys".into());

        let job = s.hold_a_job_until_panic();
        s.engine().mark_mcp_activity("measure");
        let res = other.capture_voice(take(0.5)).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains(&job) && text(&res).contains("nobody was asked to sing"), "{}", text(&res));
        body(&other.voice_to_patch(Parameters(serde_json::from_value(file(&wav)).unwrap())).await.unwrap());
        body(&other.voice_to_trajectory(Parameters(serde_json::from_value(file(&wav)).unwrap())).await.unwrap());
        body(&other.voice_to_gesture(Parameters(serde_json::from_value(file(&wav)).unwrap())).await.unwrap());
        assert_eq!(shown(), ("measure".into(), "Soft Poly Keys".into()), "the strip and the banner are the job's");
        assert!(!r.dir.join("recordings/busy.wav").exists());
        s.engine().stop_and_panic();
        for _ in 0..400 {
            if !s.job_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!s.job_running());

        let holder = ps3300_midi::Claimant { id: 9_999_002, label: "MCP session 9999002 (other)".into() };
        s.engine().claim_control(&holder, true, Duration::ZERO).unwrap();
        let res = s.capture_voice(take(0.5)).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("(other)"), "{}", text(&res));
        assert_eq!(shown().1, "Soft Poly Keys", "the holder's banner stays");
        s.engine().release_control(holder.id);

        let blocked = s.capture_voice(take(0.5)).await.unwrap();
        assert!(blocked.is_error == Some(true) && text(&blocked).contains("microphone"), "{}", text(&blocked));
        assert_eq!(shown().1, "Soft Poly Keys", "a permission refusal must not ask the player to sing");
        s.hub().agent_record_mic.set_from_window(true);
        let singing = {
            let s = s.clone();
            tokio::spawn(async move { s.capture_voice(take(1.0)).await.unwrap() })
        };
        for _ in 0..400 {
            if shown().1 == "SING NOW" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(shown().1, "SING NOW");
        let why = other.admit(Use::Record(Duration::from_secs(1))).unwrap_err();
        assert!(why.contains("recording the audio input now"), "{why}");
        body(&singing.await.unwrap());
        stop.store(true, Ordering::SeqCst);
        assert!(other.admit(Use::Record(Duration::from_secs(1))).is_ok(), "the input is free once the take is over");
    }

    #[tokio::test]
    async fn voice_to_gesture_drives_every_lane_with_both_ends_of_every_ramp() {
        let r = rig("gesture", Arc::new(AudioHub::new()));
        // "ee" opening to "ah" while it swells: F1 270 to 730, F2 2290 to 1090.
        let morph = |t: f32| {
            let u = ((t - 0.3) / 0.8).clamp(0.0, 1.0);
            (0..3).map(|i| (EE[i].0 + (AH[i].0 - EE[i].0) * u, EE[i].1 + (AH[i].1 - EE[i].1) * u)).collect()
        };
        let x = voice(SR, 1.6, |_| Some(52.0), |t| (0.1 + t / 1.2).min(1.0), morph, None);
        let wav = write(&r.dir, "g.wav", &x);
        let v = body(&r.server.voice_to_gesture(Parameters(serde_json::from_value(json!({"wav": wav})).unwrap())).await.unwrap());
        let spec: TrajectorySpec = serde_json::from_value(v["trajectory"].clone()).expect("play_trajectory accepts it");
        assert!(spec.audition_notes.len() == 1 && spec.audition_notes[0].panel.is_none(), "one key on all panels");
        let lanes = v["gesture"]["lanes"].as_array().unwrap();
        assert_eq!(lanes.len(), 3 * 5, "volume, three resonators and cutoff on each panel: {lanes:?}");
        for k in &spec.keyframes {
            let m = k.patch_target.mixer.as_ref().expect("mixer");
            assert!(m.ch1_volume.is_some() && m.ch2_volume.is_some() && m.ch3_volume.is_some(), "volume at {}", k.time_norm);
            for p in 0..3 {
                let q = k.patch_target.panel(p).expect("panel");
                assert!(q.reso_1.is_some() && q.reso_2.is_some() && q.cutoff.is_some(), "panel {p} at {}", k.time_norm);
            }
        }
        let offset = v["gesture"]["take_offset_s"].as_f64().unwrap() as f32;
        let near = |s: f32| {
            let t = (s - offset) * 1000.0 / spec.duration_ms as f32;
            spec.keyframes.iter().min_by(|a, b| (a.time_norm - t).abs().total_cmp(&(b.time_norm - t).abs())).unwrap()
        };
        let reso1 = |s: f32| voice_map::reso_hz(0, near(s).patch_target.panel(0).unwrap().reso_1.unwrap());
        let (start, end) = (reso1(0.2), reso1(1.4));
        assert!(start < 400.0 && end > 600.0, "RESO 1 follows F1 up: {start} to {end}");
        let vol = |s: f32| near(s).patch_target.mixer.as_ref().unwrap().ch1_volume.unwrap();
        assert!(vol(0.2) + 0.1 < vol(1.4), "the swell rides the mixer: {} to {}", vol(0.2), vol(1.4));
    }

    /// save_expression keeps how a take moved, and a policy then plays it by name. The app's own names,
    /// a name that is a path and a server with no folder are refused, and nothing is kept. Seen failing
    /// with the app's own names let through.
    #[tokio::test]
    async fn a_take_is_kept_as_how_it_moved_and_a_policy_plays_it_by_name() {
        let mut r = rig("expression", Arc::new(AudioHub::new()));
        let swell = |t: f32| 0.05 + 0.75 * (PI * t / 1.6).sin();
        let wav = write(&r.dir, "g.wav", &voice(SR, 1.6, |t| Some(if t < 0.8 { 52.0 } else { 57.0 }), swell, |_| AH.to_vec(), None));
        let ask = |name: &str| Parameters(serde_json::from_value(json!({ "wav": wav, "save_expression": name })).unwrap());
        let res = r.server.voice_to_gesture(ask("My swell")).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("no folder to keep an expression in"), "{}", text(&res));
        r.server.expressions = Some(ps3300_core::expression::Store::new(r.dir.join("expressions")));
        for (name, why) in [("Breathe", "a movement named \"Breathe\" already"), ("../out", "letters, digits")] {
            let res = r.server.voice_to_gesture(ask(name)).await.unwrap();
            assert!(res.is_error == Some(true) && text(&res).contains(why) && text(&res).contains("Nothing was kept or played"), "{name}: {}", text(&res));
        }
        assert!(r.server.expressions.as_ref().unwrap().names().is_empty());

        let v = body(&r.server.voice_to_gesture(ask("My swell")).await.unwrap());
        let kept = &v["expression"];
        let e = r.server.expressions.as_ref().unwrap().load("My swell").unwrap().expect("it is kept");
        assert_eq!((kept["name"].clone(), kept["lanes"].clone()), (json!("My swell"), json!(e.has())), "{kept:#}");
        assert!((e.seconds() - 1.6).abs() < 0.1, "{} s", e.seconds());
        assert_eq!(e.made_from, "a recording");
        assert!(e.pitch_at(0.4).abs() < 0.3 && (e.pitch_at(1.2) - 5.0).abs() < 0.3, "up a fourth: {} and {}", e.pitch_at(0.4), e.pitch_at(1.2));
        assert!(e.level_at(0.8, false) > -1.5 && e.level_at(0.1, false) < -6.0, "the swell: {} and {}", e.level_at(0.1, false), e.level_at(0.8, false));
        let policy = ps3300_core::policy::Policy::from_json_with_files(&kept["next"]["policy"], r.server.policy_files()).unwrap();
        assert_eq!(policy.plan()["gesture"]["expression"], "My swell");
    }

    /// A kept movement says what kind of take it came from and never what the take is called: not in
    /// the answer, its file, the log or another client's plan. The performance that plays it names the
    /// take in its file, in `take` and nowhere else (what a client is told of that file is held in
    /// performance_tools/restart_tests.rs). Seen failing with the file's name kept, as it was, and with
    /// a kept performance said to name no take.
    #[tokio::test]
    async fn a_kept_movement_never_names_its_take() {
        use ps3300_audio::consent::{Recording, Source};
        let mut r = rig("expression-unnamed", Arc::new(AudioHub::new()));
        r.server.expressions = Some(ps3300_core::expression::Store::new(r.dir.join("expressions")));
        r.server.performances = Some(ps3300_core::performance::Store::new(r.dir.join("performances")));
        let take = r.dir.join("talk with Tom.wav");
        let x = voice(SR, 1.0, |_| Some(52.0), |_| 0.8, |_| AH.to_vec(), None);
        let (lines, _guard) = crate::test_log::capture();
        for (source, says) in [
            (Source::Microphone, "a take from the microphone"),
            (Source::Unclassified, "a recording"),
            (Source::Replay, "a take played back in the app"),
            (Source::Synth, "a take of the synth"),
        ] {
            wav::write_recording(&take, &x, SR, &Recording::local(source)).unwrap();
            assert_eq!(wav::file_source(&take), source);
            let ask = json!({ "wav": take, "save_expression": format!("My {source:?}") });
            let kept = r.server.voice_to_gesture(Parameters(serde_json::from_value(ask).unwrap())).await.unwrap();
            let expression = &body(&kept)["expression"];
            let file = std::fs::read_to_string(expression["file"].as_str().unwrap()).unwrap();
            let policy = &expression["next"]["policy"];
            let look = Parameters(serde_json::from_value(json!({ "policy": policy, "dry_run": true })).unwrap());
            let plan = r.server.new_session().run_policy(look).await.unwrap();
            let played = ps3300_core::policy::Policy::from_json_with_files(policy, r.server.policy_files()).unwrap();
            let job = r.server.start_window_policy(played, None).unwrap();
            let name = r.server.keep_performance("Tonight", Default::default(), false).unwrap();
            r.server.stop_window_policy(&job, "it is kept");
            while r.server.window_policy_ended(&job).is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let mut performance = r.server.performance_store().unwrap().load(&name).unwrap();
            assert_eq!(performance.take.take().as_deref(), Some(take.as_path()), "{source:?}: the file alone names it, in `take`");
            let performance = String::from_utf8(performance.to_json().unwrap()).unwrap();
            for (at, holds) in [("file", &file), ("plan", &text(&plan)), ("performance", &performance)] {
                assert!(holds.contains(says) && !holds.contains("Tom"), "{source:?}, {at}: {holds}");
            }
            assert!(!text(&kept).contains("Tom"), "{source:?}: {}", text(&kept));
            assert_eq!(lines.with(&["kept how", says]).len(), 1, "{:?}", lines.all());
        }
        assert!(lines.with(&["kept how", "Tom"]).is_empty(), "{:?}", lines.all());
    }

    /// The tool says it destroys nothing, and no tool lists the names kept, so a second take never
    /// replaces the first, in capitals or not. Seen failing with the file renamed over the one there
    /// is and only the app's own names looked at, as it was.
    #[tokio::test]
    async fn a_second_take_never_replaces_a_kept_movement() {
        let mut r = rig("expression-twice", Arc::new(AudioHub::new()));
        let store = ps3300_core::expression::Store::new(r.dir.join("expressions"));
        r.server.expressions = Some(store.clone());
        let hum = |name: &str, long: f32| write(&r.dir, name, &voice(SR, long, |_| Some(52.0), |_| 0.8, |_| AH.to_vec(), None));
        let (first, second) = (hum("first.wav", 1.0), hum("second.wav", 1.5));
        let ask = |wav: &str, name: &str| Parameters(serde_json::from_value(json!({ "wav": wav, "save_expression": name })).unwrap());
        let v = body(&r.server.voice_to_gesture(ask(&first, "Hum")).await.unwrap());
        let file = PathBuf::from(v["expression"]["file"].as_str().unwrap());
        let kept = std::fs::read(&file).unwrap();
        for name in ["Hum", "hum", " HUM "] {
            let res = r.server.voice_to_gesture(ask(&second, name)).await.unwrap();
            let why = text(&res);
            assert!(res.is_error == Some(true) && why.contains("a movement named \"Hum\" already") && why.contains("Nothing was kept or played"), "{name}: {why}");
        }
        assert_eq!((std::fs::read(&file).unwrap(), store.names()), (kept, vec!["Hum".to_string()]));
        let tools = Ps3300McpServer::tool_definitions();
        let hints = tools.iter().find(|t| t.name == "voice_to_gesture").and_then(|t| t.annotations.as_ref()).unwrap();
        assert_eq!(hints.destructive_hint, Some(false));
    }

    /// A call that keeps a take and also plays it keeps nothing when the play is refused: the one of
    /// that name stays as it was. A name that is refused gives the play's budget back. Seen failing
    /// with the take kept before the play was checked.
    #[tokio::test]
    async fn a_play_that_is_refused_keeps_no_expression() {
        let mut r = rig("expression-refused", Arc::new(AudioHub::new()));
        let store = ps3300_core::expression::Store::new(r.dir.join("expressions"));
        r.server.expressions = Some(store.clone());
        let s = r.server.clone().with_governor(Limits { takes: 1, take_window: Duration::from_secs(600), ..Limits::default() });
        let hum = |name: &str, long: f32| write(&r.dir, name, &voice(SR, long, |_| Some(52.0), |_| 0.8, |_| AH.to_vec(), None));
        let (first, second) = (hum("first.wav", 1.0), hum("second.wav", 1.5));
        let ask = |wav: &str, name: &str| Parameters(serde_json::from_value(json!({ "wav": wav, "save_expression": name, "play": true })).unwrap());
        let res = s.voice_to_gesture(ask(&first, "Breathe")).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("Nothing was kept or played"), "{}", text(&res));
        assert_eq!(s.budget().takes_used, 0, "nothing was played");
        let v = body(&s.voice_to_gesture(ask(&first, "Mine")).await.unwrap());
        assert!(v["started"].is_object() && v["expression"]["name"] == "Mine", "{v}");
        s.engine().stop_and_panic();
        for name in ["Mine", "Another"] {
            let res = s.voice_to_gesture(ask(&second, name)).await.unwrap();
            assert!(res.is_error == Some(true) && text(&res).contains("governor allows 1 take"), "{}", text(&res));
        }
        assert_eq!(store.names(), ["Mine"]);
        let kept = store.load("Mine").unwrap().unwrap().seconds();
        assert!((kept - 1.0).abs() < 0.1, "the first take's, and it is {kept} s");
    }

    /// A play that was let in can still fail as it starts, and by then the take is kept. The answer
    /// says so, and the play's budget comes back. Seen failing with the start's own words alone.
    #[tokio::test]
    async fn a_play_that_fails_as_it_starts_says_what_was_kept() {
        let mut r = rig("expression-start", Arc::new(AudioHub::new()));
        let store = ps3300_core::expression::Store::new(r.dir.join("expressions"));
        r.server.expressions = Some(store.clone());
        let wav = write(&r.dir, "g.wav", &voice(SR, 1.0, |_| Some(52.0), |_| 0.8, |_| AH.to_vec(), None));
        r.server.engine().shutdown();
        let ask = json!({ "wav": wav, "save_expression": "Mine", "play": true });
        let res = r.server.voice_to_gesture(Parameters(serde_json::from_value(ask).unwrap())).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("trajectory not played"), "{}", text(&res));
        assert!(text(&res).ends_with("The expression Mine was kept"), "{}", text(&res));
        assert_eq!((store.names(), r.server.budget().takes_used), (vec!["Mine".to_string()], 0));
    }

    /// A tool is chosen by its row in the pages, and by the first sentence of its description, all that
    /// `ps3300 tools` prints. Each says the four things this one makes. Seen failing with every one of
    /// the four as it was.
    #[test]
    fn the_rows_and_the_first_sentence_say_all_that_voice_to_gesture_makes() {
        let row = |page: &'static str| page.lines().find(|l| l.starts_with('|') && l.contains("`voice_to_gesture`")).unwrap();
        let tools = Ps3300McpServer::tool_definitions();
        let described = tools.iter().find(|t| t.name == "voice_to_gesture").and_then(|t| t.description.as_deref()).unwrap();
        let mut missing = Vec::new();
        for (at, says) in [
            ("docs/mcp-tools.md", row(include_str!("../../../docs/mcp-tools.md"))),
            ("docs/tools/README.md", row(include_str!("../../../docs/tools/README.md"))),
            ("docs/tools/voice-and-stage.md", row(include_str!("../../../docs/tools/voice-and-stage.md"))),
            ("its first sentence", described.split(". ").next().unwrap()),
        ] {
            missing.extend(["trajectory", "save_expression", "play_from_a_key", "say_from_a_key"].into_iter().filter(|m| !says.contains(m)).map(|m| format!("{at}: {m}")));
        }
        assert!(missing.is_empty(), "{missing:#?}");
    }

    #[test]
    fn the_voice_schemas_carry_their_fields_and_ceilings() {
        let tools = Ps3300McpServer::tool_definitions();
        let get = |n: &str| tools.iter().find(|t| t.name == n).unwrap_or_else(|| panic!("{n} missing"));
        for (name, fields) in [
            ("capture_voice", &["input", "seconds", "countdown_s", "save_wav", "render"][..]),
            ("voice_to_patch", &["wav", "wav_channel", "from_s", "to_s", "render", "panels", "mode", "articulation_only", "track"]),
            ("voice_to_trajectory", &["wav", "panel", "harmony", "semitones", "bend_harmony", "play"]),
            ("voice_to_gesture", &["wav", "panels", "key", "max_volume", "play", "save_expression"]),
        ] {
            let t = get(name);
            let schema = serde_json::to_string(&t.input_schema).unwrap();
            for f in fields {
                assert!(schema.contains(f), "{name}: {f} missing from {schema}");
            }
            let d = t.description.as_deref().unwrap();
            if name != "capture_voice" {
                assert!(d.contains("velocity is ignored") && d.contains("MG1 is shared per panel") && d.contains("per panel"), "{name}: {d}");
            }
        }
    }

    /// A voice take that is a FIFO is refused before it is opened: opening a FIFO to read waits
    /// for a writer that never comes. Seen failing without the regular-file check: the read was
    /// still waiting at the 3 s limit.
    #[test]
    fn a_voice_take_that_is_a_fifo_is_refused_at_once() {
        let dir = std::env::temp_dir().join(format!("ps3300-voice-fifo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("take.wav");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status().expect("run mkfifo");
        assert!(made.success(), "mkfifo {}", fifo.display());
        let take = VoiceTake { wav: fifo.display().to_string(), ..Default::default() };
        let (tx, rx) = std::sync::mpsc::channel();
        // A thread of its own: without the check it stays blocked in the open until the process ends.
        std::thread::spawn(move || {
            let _ = tx.send(load_take(&take).map(|_| ()));
        });
        let got = rx.recv_timeout(Duration::from_secs(3)).expect("the voice take answered within 3 s");
        let err = got.unwrap_err();
        assert!(err.contains("is not a file"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
