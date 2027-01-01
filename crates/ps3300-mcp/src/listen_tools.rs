//! listen: one sound in figures over time, or a sound against the one before a change, on its own
//! router (`listen_router`), joined to the main one in `server.rs`. The arithmetic is
//! `ps3300_audio::over_time`; here the two sounds are fetched and the figures put into words.
//!
//! It plays nothing and changes nothing on the synth, so it does not pass `admit`, and it writes
//! no file. A take is read only through the recordings jail's read side, as render_take reads one.
//! A stretch of the last minute is copied out of the audio hub's ring, both sides of one call
//! counted back from the same moment.
//!
//! It refuses rather than compare what cannot be compared: a stretch the ring has written over, two
//! sides that each hold one note, not the same one in any octave, a repeat cut in where the before
//! has its start, and a file with nothing usable in it. What it cannot tell it says: whether a
//! difference is more than the patch's own wobble is known only from the repeats the caller names,
//! and no stored figure stands in for them.

use std::path::{Path, PathBuf};

use ps3300_audio::analysis::CLIP_DBFS;
use ps3300_audio::over_time::{self, Change, Comparison, Move, Onset, OverTime, Unheard, Verdict};
use ps3300_audio::{HubInput, REWIND_SECONDS, Role};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::{Ps3300McpServer, fail};
use crate::voice_map::note_name;
use crate::voice_tools::{MAX_READ_S, VoiceTake, load_take};

/// Repeats read in one call.
pub(crate) const MAX_REPEATS: usize = 8;
/// Seconds of an input read when the call does not say.
const DEFAULT_INPUT_S: f32 = 10.0;
/// The shortest stretch read, seconds.
const MIN_S: f32 = 0.1;
/// The sentence names an octave or a level that changed by this much or more, dB.
const NAMED_DB: f32 = 1.0;
/// Two held notes further apart than this are two notes, semitones.
const SAME_NOTE_SEMITONES: f32 = 0.5;
/// Moments listed at most, the largest first kept.
const MAX_MOVES: usize = 12;
/// The sentence says how long each side lasts when they differ by more than this many seconds, and
/// by more than a tenth of the longer.
const LENGTHS_APART_S: f32 = 0.5;
/// The mean of a file's channels this far under the loudest of them is warned of, dB: they cancel.
const CANCELS_DB: f32 = 10.0;
/// Channels of a file looked at for that.
const MAX_CHANNELS: u16 = 8;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListenSide {
    /// A saved take: its id from ps3300://takes, or a .wav path under recordings/. Give this or input.
    #[serde(default)]
    pub take: Option<String>,
    /// "synth" or "mic": what that input heard in the last 60 s. Give this or take.
    #[serde(default)]
    pub input: Option<String>,
    /// With take: where to start reading, seconds into the file. Default 0.
    #[serde(default)]
    pub start_s: Option<f32>,
    /// With input: how many seconds ago the stretch began. Default seconds, so that it ends now.
    #[serde(default)]
    pub ago_s: Option<f32>,
    /// Seconds to read, 0.1 to 60. Default: a take to its end, an input 10.
    #[serde(default)]
    pub seconds: Option<f32>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListenParams {
    /// The sound to describe; with before, the sound after the change.
    pub sound: ListenSide,
    /// The sound before the change: the same notes. Every difference is sound minus before.
    #[serde(default)]
    pub before: Option<ListenSide>,
    /// Takes of the before patch played again unchanged, same notes, at most 8. Their spread is the wobble each
    /// difference is held against. They are read over the before's start_s and seconds.
    #[serde(default)]
    pub repeats: Option<Vec<String>>,
}

/// A side's samples and what to call it.
struct Heard {
    samples: Vec<f32>,
    sample_rate: u32,
    /// Where it came from, for the list of files.
    from: String,
    path: Option<PathBuf>,
    warnings: Vec<String>,
}

/// A side with its times checked and its take's path resolved, nothing read yet.
enum Source {
    Take { path: PathBuf, start_s: f32, seconds: Option<f32> },
    Kept(Heard),
}

/// A side as read.
struct Read {
    heard: Heard,
    onset: Onset,
    /// The one held note, as a fractional MIDI note.
    note: Option<f32>,
    levels: OverTime,
}

/// What the call answers: the sentence, the figures and the files.
#[derive(Debug)]
struct Answer {
    sentence: String,
    figures: Value,
    files: String,
}

fn r1(x: f32) -> f64 {
    // Through f64, so that JSON writes 2.8 and not 2.799999952316284.
    (f64::from(x) * 10.0).round() / 10.0 + 0.0
}

fn r2(x: f32) -> f64 {
    (f64::from(x) * 100.0).round() / 100.0 + 0.0
}

fn octave_name(hz: f32) -> String {
    if hz >= 1_000.0 { format!("{} kHz", hz / 1_000.0) } else { format!("{hz} Hz") }
}

/// "a", "a and b", "a, b and c".
fn listed(of: &[String]) -> String {
    match of {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// "C3 +4 cents". Adding 0.0 turns the -0 a small negative rounds to into 0.
fn note_text(midi: f32) -> String {
    let (near, cents) = over_time::nearest_note(midi);
    format!("{} {:+.0} cents", note_name(near), cents.round() + 0.0)
}

/// Check that `side`, called `name` in a refusal, names one source and times that can be read.
fn checked(name: &str, side: &ListenSide) -> Result<(), String> {
    match (&side.take, &side.input) {
        (Some(_), Some(_)) => return Err(format!("{name}: give take or input, not both")),
        (None, None) => return Err(format!("{name}: give take, a saved take, or input, \"synth\" or \"mic\"")),
        (Some(_), None) if side.ago_s.is_some() => return Err(format!("{name}: ago_s counts back in an input's last minute; a take takes start_s")),
        (None, Some(_)) if side.start_s.is_some() => return Err(format!("{name}: start_s counts into a take; an input takes ago_s")),
        _ => {}
    }
    if let Some(s) = side.seconds.filter(|s| !(MIN_S..=MAX_READ_S).contains(s)) {
        return Err(format!("{name}: seconds {s} is outside {MIN_S} to {MAX_READ_S}"));
    }
    if let Some(s) = side.start_s.filter(|s| !(s.is_finite() && *s >= 0.0)) {
        return Err(format!("{name}: start_s {s} is not 0 or more"));
    }
    if let Some(s) = side.ago_s.filter(|s| !(s.is_finite() && *s >= MIN_S)) {
        return Err(format!("{name}: ago_s {s} is not {MIN_S} or more"));
    }
    if let (Some(ago), Some(seconds)) = (side.ago_s, side.seconds)
        && seconds > ago
    {
        return Err(format!("{name}: {seconds} s that began {ago} s ago are not over yet"));
    }
    Ok(())
}

/// The stretch of `input` that `side` asks for, counted back from sample `now`. The ring keeps
/// [`REWIND_SECONDS`]; a stretch that began before that is refused with the oldest second held.
fn stretch(name: &str, role: Role, input: &HubInput, now: u64, side: &ListenSide) -> Result<Heard, String> {
    let sr = f64::from(input.sample_rate);
    let seconds = side.seconds.unwrap_or_else(|| side.ago_s.map_or(DEFAULT_INPUT_S, |a| a.min(DEFAULT_INPUT_S)));
    let ago = side.ago_s.unwrap_or(seconds);
    let samples = |s: f32| (f64::from(s) * sr).round() as u64;
    let gone = |oldest: u64| {
        let held = (now.saturating_sub(oldest) as f64 / sr * 10.0).floor() / 10.0;
        format!(
            "{name}: the {} input no longer has the sound from {ago} s ago. The oldest second it still holds began {held:.1} s ago \
             (it keeps {REWIND_SECONDS} s at most). Save a sound that has to last with capture_last, then give it as a take",
            role.name()
        )
    };
    let kept = now.min(samples(REWIND_SECONDS as f32));
    if samples(ago) > kept {
        return Err(gone(now - kept));
    }
    let from = now - samples(ago);
    let to = (from + samples(seconds)).min(now);
    let mut x = Vec::new();
    if let Err(lost) = input.read_into(from, to, &mut x) {
        // Asked for the whole minute, the ring may have moved on by a block since `now`.
        if lost.oldest.saturating_sub(from) > samples(0.5) || lost.oldest >= to {
            return Err(gone(lost.oldest));
        }
        let from = (lost.oldest + samples(0.1)).min(to);
        input.read_into(from, to, &mut x).map_err(|l| gone(l.oldest))?;
    }
    if x.is_empty() {
        return Err(format!("{name}: the {} input ({}) has heard nothing yet", role.name(), input.device));
    }
    Ok(Heard {
        samples: x,
        sample_rate: input.sample_rate,
        from: format!("{} s of the {} input ({}), from {} s ago; not in a file, capture_last keeps it", r1(seconds), role.name(), input.device, r1(ago)),
        path: None,
        warnings: input
            .not_live_reason()
            .map(|why| format!("{name}: the {} input is not delivering ({why}), so ago_s counts back from the last it heard, not from now", role.name()))
            .into_iter()
            .collect(),
    })
}

/// The level of `x`, dB; not a number when a sample is not one.
fn rms_db(x: &[f32]) -> f32 {
    (10.0 * (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64).log10()) as f32
}

/// A stretch of the file at `path`: one channel of it, or the mean of them all.
fn part(path: &Path, from_s: f32, seconds: Option<f32>, channel: Option<u16>) -> VoiceTake {
    VoiceTake {
        wav: path.display().to_string(),
        from_s: Some(from_s),
        to_s: seconds.map(|s| from_s + s),
        wav_channel: channel,
        ..Default::default()
    }
}

/// The mean can hide a clipped channel. Check each channel while reading it for cancellation.
/// Return how far the mean lies below the loudest channel in dB and which channel that is.
fn check_channels(path: &Path, start_s: f32, seconds: Option<f32>, mean: &[f32], clipped: &mut Option<u16>) -> Option<(f32, u16)> {
    let mut level = |channel: u16| {
        let (x, _, _) = load_take(&part(path, start_s, seconds, Some(channel))).ok()?;
        if clipped.is_none() && over_time::reaches_clip_line(&x) {
            *clipped = Some(channel);
        }
        Some((rms_db(&x), channel))
    };
    // A mono file has no channel 2, which is found from its header.
    let loudest = (2..=MAX_CHANNELS).map_while(&mut level).max_by(|a, b| a.0.total_cmp(&b.0))?;
    let loudest = level(1).filter(|first| first.0 > loudest.0).unwrap_or(loudest);
    let mean = rms_db(mean);
    (mean < loudest.0 - CANCELS_DB && loudest.0 > over_time::SILENT_DBFS).then_some((loudest.0 - mean.max(over_time::LOWEST_DBFS), loudest.1))
}

/// Read and measure one side. Blocking: it reads a WAV and analyses it.
fn read_side(name: &str, source: Source) -> Result<Read, String> {
    let mut clipped_channel = None;
    let mut heard = match source {
        Source::Kept(heard) => heard,
        Source::Take { path, start_s, seconds } => {
            let (samples, sample_rate, _) = load_take(&part(&path, start_s, seconds, None)).map_err(|e| format!("{name}: {e}"))?;
            let mut warnings = Vec::new();
            let full = samples.len() as f32 >= MAX_READ_S * sample_rate as f32 - 1.0;
            // The file goes on only if as little as a side may last can be read after that.
            let later = part(&path, start_s + MAX_READ_S, None, None);
            if full && seconds.is_none() && load_take(&later).is_ok_and(|(rest, _, _)| rest.len() as f32 >= MIN_S * sample_rate as f32) {
                warnings.push(format!("{name}: {MAX_READ_S} s were read, the most one call reads, and the file goes on; start_s and seconds read a later stretch"));
            }
            if let Some((by, loudest)) = check_channels(&path, start_s, seconds, &samples, &mut clipped_channel) {
                let why = format!("{name}: the file's channels cancel: their mean, which is what is read, lies {by:.0} dB under channel {loudest}");
                if over_time::onset(&samples, sample_rate).silent {
                    return Err(format!("{why}, and holds no sound. Save that channel by itself as a mono WAV"));
                }
                warnings.push(why);
            }
            Heard { samples, sample_rate, from: path.display().to_string(), warnings, path: Some(path) }
        }
    };
    if !over_time::RATES_HZ.contains(&heard.sample_rate) {
        let (low, high) = (over_time::RATES_HZ.start(), over_time::RATES_HZ.end());
        return Err(format!("{name}: a sample rate of {} Hz cannot be read; {low} to {high} Hz can", heard.sample_rate));
    }
    let onset = over_time::onset(&heard.samples, heard.sample_rate);
    let unusable = over_time::unusable(&heard.samples);
    if unusable > 0 {
        let why = format!("{name}: {unusable} of {} samples are not a number or are past +40 dBFS, which no input gives", heard.samples.len());
        if onset.silent {
            return Err(format!("{why}, and the rest holds no sound"));
        }
        heard.warnings.push(format!("{why}; they were read as silence"));
    }
    if clipped_channel.is_some() || over_time::reaches_clip_line(&heard.samples) {
        let channel = clipped_channel.map_or(String::new(), |c| format!(" on channel {c}"));
        heard.warnings.push(format!(
            "{name}: possible clipping{channel}. The peak reached or exceeded {CLIP_DBFS} dBFS. Flattened peaks can add harmonics and distort the octave levels."
        ));
    }
    let levels = over_time::read(&heard.samples, heard.sample_rate, onset.at_s).ok_or_else(|| format!("{name}: it holds no sound to read"))?;
    let note = over_time::held_note(&heard.samples, heard.sample_rate, onset.at_s);
    Ok(Read { heard, onset, note, levels })
}

fn start_figures(o: &Onset) -> Value {
    match (o.silent, o.already_sounding) {
        (true, _) => json!("silence"),
        (_, true) => json!("already sounding at the first sample"),
        _ => json!(r2(o.at_s)),
    }
}

/// Each octave's figures beside its name, a list from the lowest up: an object's keys would come
/// out in the order of the alphabet, 1 kHz before 63 Hz.
fn by_octave<T: Into<Value>>(octaves_hz: &[f32], figures: impl Iterator<Item = T>) -> Value {
    octaves_hz.iter().zip(figures).map(|(hz, db)| json!({ "octave": octave_name(*hz), "db": db.into() })).collect()
}

fn rounded(v: Vec<f32>) -> Value {
    json!(v.into_iter().map(r1).collect::<Vec<_>>())
}

/// One sound in figures. The steps run from the first sample read.
fn describe(sound: &Read) -> Result<Answer, String> {
    let (x, sr) = (&sound.heard.samples, sound.heard.sample_rate);
    let all = over_time::read(x, sr, 0.0).ok_or("sound: it holds no sound to read")?;
    let seconds = x.len() as f32 / sr as f32;
    // The level from the onset on, so that a silence before the sound does not count against it.
    let (level, octaves) = (sound.levels.level_dbfs(), sound.levels.octaves_dbfs());
    let loudest = octaves.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(o, db)| (sound.levels.octaves_hz[o], *db));
    let notes = sound.note.map_or("notes not checked".to_string(), |m| format!("one held note, {}", note_text(m)));
    let peak = all.peak_dbfs();
    let sentence = match loudest {
        _ if sound.onset.silent => format!("Silence for {:.1} s: level {level:.1} dBFS, peak {peak:.1} dBFS.", seconds),
        Some((hz, db)) => {
            let starts = if sound.onset.already_sounding {
                "already sounding at the first sample".to_string()
            } else {
                format!("starting {:.2} s in", sound.onset.at_s)
            };
            format!(
                "{seconds:.1} s of sound, {starts}: level {level:.1} dBFS, peak {peak:.1} dBFS, strongest in the {} octave ({db:.1} dBFS); {notes}.",
                octave_name(hz)
            )
        }
        None => format!("{seconds:.1} s of sound at level {level:.1} dBFS; its sample rate, {sr} Hz, holds none of the octaves whole."),
    };
    let mut figures = json!({
        "seconds": r2(seconds),
        "sample_rate": sr,
        "starts_at_s": start_figures(&sound.onset),
        "level_dbfs": r1(level),
        "peak_dbfs": r1(peak),
        "octaves_dbfs": by_octave(&sound.levels.octaves_hz, octaves.into_iter().map(r1)),
        "note": notes,
        "step_s": over_time::STEP_S,
        "steps_from_the_first_sample": {
            "level_dbfs": rounded(all.level_steps_dbfs()),
            "peak_dbfs": rounded(all.peak_steps_dbfs()),
            "octaves_dbfs": by_octave(&all.octaves_hz, (0..all.octaves_hz.len()).map(|o| rounded(all.octave_steps_dbfs(o)))),
        },
    });
    left_out(&mut figures, &all.left_out_hz);
    let sentence = sentence + warnings(&mut figures, [&sound.heard].into_iter());
    Ok(Answer { sentence, figures, files: format!("Read: {}", sound.heard.from) })
}

fn left_out(figures: &mut Value, hz: &[f32]) {
    if !hz.is_empty() {
        let names: Vec<String> = hz.iter().map(|h| octave_name(*h)).collect();
        figures["octaves_left_out"] = json!(format!("{}: past the file's top frequency", listed(&names)));
    }
}

/// Put what limits the reading into the figures; what the sentence then adds.
fn warnings<'a>(figures: &mut Value, of: impl Iterator<Item = &'a Heard>) -> &'static str {
    let said: Vec<&String> = of.flat_map(|h| &h.warnings).collect();
    if said.is_empty() {
        return "";
    }
    figures["warnings"] = json!(said);
    " Read the warnings in the figures first."
}

/// Refuse a repeat that starts another way than the before: it would be held against another part
/// of the note, and that difference would read as wobble.
fn repeats_start_alike(before: &Read, repeats: &[Read]) -> Result<(), String> {
    let start = |o: &Onset| match (o.silent, o.already_sounding) {
        (true, _) => "is silence",
        (_, true) => "was already sounding at its first sample",
        _ => "holds the start of its sound",
    };
    let said = start(&before.onset);
    if let Some((i, r)) = repeats.iter().enumerate().find(|(_, r)| start(&r.onset) != said) {
        return Err(format!(
            "repeat {} {}, and the before {said}. Held against each other, two parts of a note would read as wobble. Repeats are read over the before's start_s and seconds",
            i + 1,
            start(&r.onset)
        ));
    }
    Ok(())
}

/// Refuse two sides that each hold one note, not the same one in any octave; else what can be said
/// of the notes.
fn notes_of(before: &Read, sound: &Read, repeats: &[Read]) -> Result<String, String> {
    for (i, r) in repeats.iter().enumerate() {
        if let (Some(b), Some(n)) = (before.note, r.note)
            && (b - n).abs() > SAME_NOTE_SEMITONES
        {
            return Err(format!("two different notes: before holds {} and repeat {} holds {}. A repeat plays the same notes", note_text(b), i + 1, note_text(n)));
        }
    }
    match (before.note, sound.note) {
        // An octave panel brought in under a held key, or a range changed, is the change asked about.
        (Some(b), Some(s)) if (s - b).abs() > SAME_NOTE_SEMITONES && ((s - b) - ((s - b) / 12.0).round() * 12.0).abs() <= SAME_NOTE_SEMITONES => {
            let octaves = ((s - b) / 12.0).round().abs();
            Ok(format!(
                "the lowest note is {} {}, {} before and {} after: a panel or a range changed, or another key was played",
                if octaves > 1.0 { format!("{octaves} octaves") } else { "an octave".into() },
                if s < b { "lower" } else { "higher" },
                note_text(b),
                note_text(s)
            ))
        }
        (Some(b), Some(s)) if (b - s).abs() > SAME_NOTE_SEMITONES => Err(format!(
            "two different notes: before holds {} and sound holds {}. The octaves would show the notes, not the change. Play the same note for both",
            note_text(b),
            note_text(s)
        )),
        (Some(b), Some(s)) => Ok(format!("one held note in both, {} before and {} after", note_text(b), note_text(s))),
        _ => Ok("notes not checked".into()),
    }
}

fn verdict_text(v: Verdict) -> &'static str {
    match v {
        Verdict::OutsideWobble => "outside the wobble",
        Verdict::NotToldApart => "not told apart",
        Verdict::WobbleUnknown => "wobble unknown",
    }
}

fn change_figures(c: &Change) -> Value {
    let mut out = json!({ "db": r1(c.db), "verdict": verdict_text(c.verdict()) });
    if let Some(w) = c.wobble_db {
        out["wobble_db"] = json!(r1(w));
    }
    out
}

/// Whether the sentence names `c`.
fn is_named(c: &Change) -> bool {
    c.db.abs() >= NAMED_DB && c.verdict() != Verdict::NotToldApart
}

fn up_or_down(db: f32, at_least: bool) -> String {
    format!("{} {}{:.1} dB", if db > 0.0 { "up" } else { "down" }, if at_least { "at least " } else { "" }, db.abs())
}

fn louder_or_quieter(db: f32) -> String {
    format!("{:.1} dB {}", db.abs(), if db > 0.0 { "louder" } else { "quieter" })
}

/// The octaves that changed, in words: as recorded, or against a change of level that most of
/// them share. A change of level that no octave shows is said by itself.
fn tone_text(c: &Comparison) -> String {
    let shared = c.together_db.filter(|db| db.abs() >= NAMED_DB && c.level.verdict() != Verdict::NotToldApart);
    let named: Vec<String> = c
        .octaves
        .iter()
        .filter_map(|o| {
            let apart = shared.map_or(o.as_recorded, |db| o.against_shared(db))?;
            is_named(&apart).then(|| format!("the {} octave {}", octave_name(o.hz), up_or_down(apart.db, o.unheard.is_some())))
        })
        .collect();
    match (shared, named.is_empty()) {
        (Some(db), true) => format!("{} with no change of tone", louder_or_quieter(db)),
        (Some(db), false) => format!("{} in most octaves, and against that {}", louder_or_quieter(db), listed(&named)),
        (None, true) if is_named(&c.level) && c.wobble_steps.is_some() => {
            format!("{} as a whole, though no octave's change can be told apart from the wobble of the repeats", louder_or_quieter(c.level.db))
        }
        (None, true) if is_named(&c.level) => {
            format!("{} as a whole, and that lies outside the octaves: none of them differs by {NAMED_DB} dB or more", louder_or_quieter(c.level.db))
        }
        (None, false) if c.wobble_steps.is_some() => format!("{}, every other octave under {NAMED_DB} dB or not told apart from the wobble", listed(&named)),
        (None, false) => format!("{}, every other octave under {NAMED_DB} dB", listed(&named)),
        (None, true) if c.wobble_steps.is_some() => "no octave's change can be told apart from the wobble of the repeats".into(),
        (None, true) => format!("no octave differs by {NAMED_DB} dB or more"),
    }
}

/// The moment with the largest of the `listed_moves`, in words, with the octaves that moved with it.
fn moves_text(listed_moves: &[Move]) -> Option<String> {
    let real: Vec<&Move> = listed_moves.iter().filter(|m| m.repeats_do_it != Some(true)).collect();
    let most = real.iter().max_by(|a, b| a.db.abs().total_cmp(&b.db.abs()))?;
    let mut with: Vec<&&Move> = real
        .iter()
        .filter(|m| m.in_after == most.in_after && m.alone == most.alone && m.db * most.db > 0.0 && (m.at_s - most.at_s).abs() <= over_time::STEP_S)
        .collect();
    let rest = real.len() - with.len();
    let until_s = with.iter().map(|m| m.until_s).fold(most.until_s, f32::max);
    let when = if until_s - most.at_s > over_time::STEP_S { format!("from {:.2} to {until_s:.2} s", most.at_s) } else { format!("{:.2} s", most.at_s) };
    let (one, other) = if most.in_after { ("sound", "before") } else { ("before", "sound") };
    with.sort_by(|a, b| a.hz.total_cmp(&b.hz));
    let names: Vec<String> = with.iter().map(|m| octave_name(m.hz)).collect();
    let (noun, rises, falls) = if names.len() == 1 { ("octave", "rises by", "falls by") } else { ("octaves", "rise by up to", "fall by up to") };
    Some(format!(
        "{when} after the onset the {} {noun} {} {:.0} dB {}{}",
        listed(&names),
        if most.db > 0.0 { rises } else { falls },
        most.db.abs(),
        if most.alone { format!("in the {one} alone") } else { format!("more in the {one} than in the {other}") },
        if rest > 0 { format!(" ({rest} more listed)") } else { String::new() }
    ))
}

/// Why the two cannot be laid over each other in time, when they cannot, and what follows from it.
fn not_lined_up(before: &Read, sound: &Read) -> Option<String> {
    let (b, s) = (before.onset.already_sounding, sound.onset.already_sounding);
    let which = match (b, s) {
        (true, true) => "both were",
        (true, false) => "the before was",
        (false, true) => "the sound was",
        (false, false) => return None,
    };
    Some(format!(
        "{which} already sounding at the first sample, so these may be different parts of the note, and level and octaves may differ by that alone; no times can be given"
    ))
}

/// How much of the two was compared, when one lasts longer than the other.
fn lengths_text(before: &Read, sound: &Read, compared_s: f32) -> Option<String> {
    let lasts = |r: &Read| r.heard.samples.len() as f32 / r.heard.sample_rate as f32 - r.levels.from_s;
    let (b, s) = (lasts(before), lasts(sound));
    ((b - s).abs() > LENGTHS_APART_S.max(0.1 * b.max(s)))
        .then(|| format!("compared over the first {} s only, since from its onset the sound's recording lasts {s:.1} s and the before's {b:.1} s", r2(compared_s)))
}

/// The sound against the before, in figures.
fn against(before: &Read, sound: &Read, repeats: &[Read]) -> Result<Answer, String> {
    let notes = notes_of(before, sound, repeats)?;
    repeats_start_alike(before, repeats)?;
    let again: Vec<OverTime> = repeats.iter().map(|r| r.levels.clone()).collect();
    let c = over_time::compare(&before.levels, &sound.levels, &again);
    let compared_s = c.steps as f32 * over_time::STEP_S;
    let adrift = not_lined_up(before, sound);
    let wobble = match c.wobble_steps {
        None => "one take, wobble unknown".to_string(),
        Some(steps) => format!("wobble read from the before and {} repeat{} over {} s", repeats.len(), if repeats.len() == 1 { "" } else { "s" }, r2(steps as f32 * over_time::STEP_S)),
    };
    // The largest moves are listed, and the sentence speaks of those alone.
    let mut moves = c.moves.clone();
    moves.sort_by(|a, b| b.db.abs().total_cmp(&a.db.abs()));
    let more = moves.len().saturating_sub(MAX_MOVES);
    moves.truncate(MAX_MOVES);
    moves.sort_by(|a, b| a.at_s.total_cmp(&b.at_s).then(a.hz.total_cmp(&b.hz)));

    // What limits every figure comes before them.
    let mut parts: Vec<String> = adrift.iter().cloned().collect();
    parts.push(match (before.onset.silent, sound.onset.silent) {
        (true, true) => "both are silence".to_string(),
        (false, true) => format!("the sound is silence, at {:.1} dBFS, and the before is not", sound.levels.level_dbfs()),
        (true, false) => format!("the before is silence, at {:.1} dBFS, and the sound is not", before.levels.level_dbfs()),
        (false, false) => tone_text(&c),
    });
    if adrift.is_none() {
        parts.extend(moves_text(&moves));
    }
    parts.extend(lengths_text(before, sound, compared_s));
    parts.push(wobble.clone());
    parts.push(notes.clone());
    let sentence = format!("The sound against the before: {}.", parts.join("; "));

    let side = |r: &Read| {
        json!({
            "seconds": r2(r.heard.samples.len() as f32 / r.heard.sample_rate as f32),
            "starts_at_s": start_figures(&r.onset),
            "level_dbfs": r1(r.levels.level_dbfs()),
            "peak_dbfs": r1(r.levels.peak_dbfs()),
        })
    };
    let octaves: Vec<Value> = c
        .octaves
        .iter()
        .map(|o| {
            let mut out = json!({ "octave": octave_name(o.hz), "before_dbfs": r1(o.before_dbfs), "sound_dbfs": r1(o.after_dbfs) });
            let quiet = match o.unheard {
                None => "too quiet to compare in both",
                Some(Unheard::Before) => "too quiet to compare in the before",
                Some(Unheard::After) => "too quiet to compare in the sound",
            };
            let figure = |c: &Option<Change>| c.as_ref().map_or(json!(quiet), change_figures);
            out["as_recorded"] = figure(&o.as_recorded);
            out["level_matched"] = figure(&o.level_matched);
            if o.unheard.is_some() && (o.as_recorded.is_some() || o.level_matched.is_some()) {
                out["at_least"] = json!(true);
            }
            out
        })
        .collect();
    let mut figures = json!({
        "sound": side(sound),
        "before": side(before),
        "compared_s": r2(compared_s),
        "level": change_figures(&c.level),
        "peak_db": r1(c.peak_db),
        "octaves": octaves,
        "wobble": wobble,
        "notes": notes,
    });
    if let Some(why) = adrift {
        figures["steps"] = json!(why);
    } else {
        figures["moves_in_one_and_not_the_other"] = json!(
            moves
                .iter()
                .map(|m| {
                    let mut out = json!({ "at_s": r2(m.at_s), "octave": octave_name(m.hz), "db": r1(m.db), "in": if m.in_after { "sound" } else { "before" } });
                    if m.until_s > m.at_s {
                        out["until_s"] = json!(r2(m.until_s));
                    }
                    if !m.alone {
                        out["more_than_in_the_other"] = json!(true);
                    }
                    if m.repeats_do_it == Some(true) {
                        out["verdict"] = json!("not told apart: the repeats do it too");
                    } else if m.repeats_do_it.is_none() && !repeats.is_empty() {
                        out["verdict"] = json!("wobble unknown: the repeats end before it");
                    }
                    out
                })
                .collect::<Vec<_>>()
        );
        if more > 0 {
            figures["smaller_moves_left_out"] = json!(more);
        }
        let row = |v: &Vec<Option<f32>>| json!(v.iter().map(|db| db.map(r1)).collect::<Vec<_>>());
        let hz: Vec<f32> = c.octaves.iter().map(|o| o.hz).collect();
        figures["steps"] = json!({
            "step_s": over_time::STEP_S,
            "from": "the onset of each; sound minus before, dB, as recorded; null is too quiet to compare",
            "level_db": rounded(c.level_steps_db.clone()),
            "octaves_db": by_octave(&hz, c.octave_steps_db.iter().map(row)),
        });
    }
    let missing: Vec<f32> = over_time::OCTAVES_HZ.iter().copied().filter(|hz| !c.octaves.iter().any(|o| o.hz == *hz)).collect();
    left_out(&mut figures, &missing);
    let sentence = sentence + warnings(&mut figures, [sound, before].into_iter().chain(repeats).map(|r| &r.heard));
    let mut files = format!("Read:\nsound: {}\nbefore: {}", sound.heard.from, before.heard.from);
    for (i, r) in repeats.iter().enumerate() {
        files += &format!("\nrepeat {}: {}", i + 1, r.heard.from);
    }
    Ok(Answer { sentence, figures, files })
}

/// Read every side and answer. Blocking.
fn listen_to(sound: Source, before: Option<Source>, repeats: Vec<Source>) -> Result<Answer, String> {
    let sound = read_side("sound", sound)?;
    let Some(before) = before else { return describe(&sound) };
    let before = read_side("before", before)?;
    let repeats = repeats.into_iter().enumerate().map(|(i, r)| read_side(&format!("repeat {}", i + 1), r)).collect::<Result<Vec<_>, _>>()?;
    // The same file twice would read as a patch that never moves.
    let paths: Vec<&PathBuf> = [&before, &sound].into_iter().chain(&repeats).filter_map(|r| r.heard.path.as_ref()).collect();
    for (i, r) in repeats.iter().enumerate() {
        if r.heard.path.as_ref().is_some_and(|p| paths.iter().filter(|q| **q == p).count() > 1) {
            return Err(format!("repeat {} is {}, which this call already reads. A repeat is another take of the before patch", i + 1, r.heard.from));
        }
    }
    against(&before, &sound, &repeats)
}

#[tool_router(router = listen_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    #[tool(
        description = "Tell what a sound is, or what a change did to it, in figures over time. With sound alone: level, peak and the \
            level in each octave from 31.5 Hz to 8 kHz every 0.25 s, and the note if one is held. With before too: sound minus \
            before per octave, as recorded and at one level, and when in the note an octave moved in one alone. A side is a \
            saved take or a stretch of the last 60 s of an input; save a before with capture_last if it has to last longer. \
            Warns of possible clipping on each source. Without repeats it cannot say whether a difference is more than wobble. Plays nothing and needs no control.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn listen(&self, params: Parameters<ListenParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("listen");
        match self.listen_answer(params.0).await {
            Ok(a) => Ok(CallToolResult::success(vec![
                ContentBlock::text(a.sentence),
                ContentBlock::text(a.figures.to_string()),
                ContentBlock::text(a.files),
            ])),
            Err(why) => {
                tracing::warn!("listen: refused: {why}");
                fail(format!("{}. Nothing was compared.", why.trim_end_matches('.')))
            }
        }
    }
}

impl Ps3300McpServer {
    async fn listen_answer(&self, p: ListenParams) -> Result<Answer, String> {
        // Both sides of a call count back from one moment.
        let now: Vec<_> = Role::ALL.into_iter().filter_map(|r| self.hub().input(r).map(|i| (r, i.written(), i))).collect();
        let jail = self.recording_input_jail("listen");
        let mut grants = Vec::new();
        let mut taken = |name: &str, take: &str, start_s: Option<f32>, seconds: Option<f32>| {
            let path = crate::take_tools::resolve_take(&jail, take).map_err(|e| format!("{name}: {e}"))?;
            if let Some(grant) = self.grant_for_take(&path)? {
                grants.push(grant);
            }
            Ok::<_, String>(Source::Take { path, start_s: start_s.unwrap_or(0.0), seconds })
        };
        let mut source = |name: &str, side: &ListenSide| {
            checked(name, side)?;
            if let Some(take) = &side.take {
                return taken(name, take, side.start_s, side.seconds);
            }
            let asked = side.input.as_deref().unwrap_or_default();
            let role = Role::parse(asked).ok_or_else(|| format!("{name}: input {asked:?} is not \"synth\" or \"mic\""))?;
            let (_, at, input) = now.iter().find(|(r, _, _)| *r == role).ok_or_else(|| format!("{name}: the audio hub has no {asked} input open"))?;
            stretch(name, role, input, *at, side).map(Source::Kept)
        };
        let repeats = p.repeats.unwrap_or_default();
        if repeats.len() > MAX_REPEATS {
            return Err(format!("repeats: {} given, at most {MAX_REPEATS}", repeats.len()));
        }
        if !repeats.is_empty() && p.before.is_none() {
            return Err("repeats: give before too; they are takes of the before patch played again".into());
        }
        let sound = source("sound", &p.sound)?;
        let before = p.before.as_ref().map(|b| source("before", b)).transpose()?;
        let span = p.before.as_ref().filter(|b| b.take.is_some()).map_or((None, None), |b| (b.start_s, b.seconds));
        let repeats = repeats.iter().enumerate().map(|(i, r)| taken(&format!("repeat {}", i + 1), r, span.0, span.1)).collect::<Result<Vec<_>, _>>()?;
        let answer = crate::jobs::blocking(move || listen_to(sound, before, repeats)).await.map_err(|e| format!("the reading task failed: {e}"))??;
        for grant in grants {
            grant.check()?;
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use ps3300_audio::hub::Writer;
    use ps3300_audio::{AudioHub, wav};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::save_jail::SaveJail;
    use ps3300_midi::{Engine, EngineConfig};

    const SR: u32 = 48_000;

    /// A server over its own temporary folder and its own audio hub.
    struct Bench {
        dir: PathBuf,
        s: Ps3300McpServer,
        hub: Arc<AudioHub>,
    }

    impl Bench {
        fn new(tag: &str) -> Self {
            let dir = ps3300_core::test_dir::fresh(&format!("listen-{tag}"));
            std::fs::create_dir_all(dir.join("recordings")).unwrap();
            let hub = Arc::new(AudioHub::new());
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let s = Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.join("presets")), hub.clone())
                .with_capture_jail(SaveJail::new("capture_last", Some(dir.join("recordings")), vec![]).require_extension("wav"));
            Self { dir, s, hub }
        }

        fn save(&self, id: &str, x: &[f32]) {
            let recording = ps3300_audio::consent::Recording::local(ps3300_audio::consent::Source::Synth);
            wav::write_recording(&self.dir.join(format!("recordings/{id}.wav")), x, SR, &recording).unwrap();
        }

        fn hear(&self, seconds: &[&[f32]]) -> Writer {
            let (input, mut w) = HubInput::synthetic("synthetic interface", 0, SR);
            for x in seconds {
                w.push(x);
            }
            self.hub.insert(Role::Synth, input);
            w
        }

        async fn ask(&self, v: Value) -> CallToolResult {
            self.s.listen(Parameters(serde_json::from_value(v).unwrap())).await.unwrap()
        }

        /// The sentence and the figures of a call that is answered.
        async fn told(&self, v: Value) -> (String, Value) {
            let r = self.ask(v).await;
            assert_ne!(r.is_error, Some(true), "{r:?}");
            assert_eq!(r.content.len(), 3, "the sentence, the figures, the files: {r:?}");
            assert!(r.content.iter().all(|c| c.as_text().is_some()), "no picture");
            (text(&r, 0), serde_json::from_str(&text(&r, 1)).unwrap())
        }

        async fn refused(&self, v: Value) -> String {
            let (lines, _guard) = crate::test_log::capture();
            let r = self.ask(v).await;
            assert_eq!(r.is_error, Some(true), "{r:?}");
            assert_eq!(lines.with(&["WARN", "listen: refused"]).len(), 1, "the refusal is logged: {:?}", lines.all());
            text(&r, 0)
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.s.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn text(r: &CallToolResult, at: usize) -> String {
        r.content[at].as_text().unwrap().text.clone()
    }

    /// A tenth of a second of silence, then `seconds` of harmonics of `hz` up to 14 kHz, those over
    /// 3 kHz raised by `top_db`.
    fn note(hz: f32, seconds: f32, top_db: f32) -> Vec<f32> {
        let mut x = vec![0.0f32; ((seconds + 0.1) * SR as f32) as usize];
        let on = SR as usize / 10;
        for h in (1..).take_while(|h| *h as f32 * hz < 14_000.0) {
            let f = hz * h as f32;
            let a = 0.05 / (h as f32).sqrt() * if f > 3_000.0 { 10f32.powf(top_db / 20.0) } else { 1.0 };
            for (i, v) in x[on..].iter_mut().enumerate() {
                let t = i as f64 / f64::from(SR);
                *v += a * (std::f64::consts::TAU * f64::from(f) * t + f64::from(h) * 1.7).sin() as f32 * (t as f32 / 0.02).min(1.0);
            }
        }
        x
    }

    fn scaled(x: &[f32], db: f32) -> Vec<f32> {
        x.iter().map(|v| v * 10f32.powf(db / 20.0)).collect()
    }

    fn octave<'a>(v: &'a Value, name: &str) -> &'a Value {
        v["octaves"].as_array().unwrap().iter().find(|o| o["octave"] == name).unwrap_or_else(|| panic!("no {name}: {v}"))
    }

    #[tokio::test]
    async fn one_sound_is_described_and_silence_is_read() {
        let b = Bench::new("one");
        b.save("a", &note(110.0, 2.0, 0.0));
        b.save("still", &vec![0.0; SR as usize]);
        let (said, v) = b.told(json!({"sound": {"take": "a"}})).await;
        assert!(said.contains("2.1 s of sound, starting 0.10 s in") && said.contains("one held note, A2 "), "{said}");
        let steps = &v["steps_from_the_first_sample"]["octaves_dbfs"][2];
        assert_eq!((steps["octave"].as_str(), steps["db"].as_array().unwrap().len()), (Some("125 Hz"), 8), "{v}");
        let (said, v) = b.told(json!({"sound": {"take": "still"}})).await;
        assert!(said.starts_with("Silence for 1.0 s"), "{said}");
        assert_eq!(v["starts_at_s"], "silence");
        let (said, _) = b.told(json!({"sound": {"take": "still"}, "before": {"take": "a"}})).await;
        assert!(said.contains("the sound is silence") && said.contains("the before is not"), "{said}");
    }

    #[tokio::test]
    async fn a_change_of_tone_and_a_change_of_level_are_told_apart() {
        let b = Bench::new("tone");
        let x = note(110.0, 2.0, 0.0);
        b.save("a", &x);
        b.save("bright", &note(110.0, 2.0, 3.0));
        b.save("quiet", &scaled(&x, -12.0));
        let (said, v) = b.told(json!({"sound": {"take": "bright"}, "before": {"take": "a"}})).await;
        assert!(said.contains("the 4 kHz octave up 2.") && said.contains("the 8 kHz octave up 3.0 dB"), "{said}");
        assert!(!said.contains("2 kHz octave") && !said.contains("500 Hz") && !said.contains("after the onset"), "{said}");
        assert!(said.contains("one take, wobble unknown") && said.contains("one held note in both"), "{said}");
        assert_eq!(octave(&v, "8 kHz")["as_recorded"]["db"], 3.0, "{v}");
        assert!(octave(&v, "8 kHz")["as_recorded"].get("wobble_db").is_none(), "{v}");
        let (said, v) = b.told(json!({"sound": {"take": "quiet"}, "before": {"take": "a"}})).await;
        assert!(said.contains("12.0 dB quieter with no change of tone"), "{said}");
        assert_eq!((octave(&v, "1 kHz")["as_recorded"]["db"].as_f64(), octave(&v, "1 kHz")["level_matched"]["db"].as_f64()), (Some(-12.0), Some(0.0)), "{v}");
    }

    #[tokio::test]
    async fn a_low_note_that_comes_in_late_is_named_with_its_time() {
        let b = Bench::new("late");
        let x = note(330.0, 4.0, 0.0);
        let mut y = x.clone();
        for (i, v) in y.iter_mut().enumerate().skip((2.6 * SR as f32) as usize) {
            let t = i as f32 / SR as f32 - 2.6;
            *v += 0.1 * (t / 0.05).min(1.0) * (std::f32::consts::TAU * 55.0 * t).sin();
        }
        b.save("a", &x);
        b.save("late", &y);
        let (said, v) = b.told(json!({"sound": {"take": "late"}, "before": {"take": "a"}})).await;
        assert!(said.contains("2.50 s after the onset the 63 Hz octave rises by") && !said.contains("more listed") && said.contains("in the sound alone"), "{said}");
        assert_eq!(v["moves_in_one_and_not_the_other"][0]["at_s"], 2.5, "{v}");
        // Both cut out of the middle: nothing says how their times lie against each other.
        let (said, v) = b.told(json!({"sound": {"take": "late", "start_s": 1.0}, "before": {"take": "a", "start_s": 1.0}})).await;
        assert!(said.contains("both were already sounding") && !said.contains("after the onset"), "{said}");
        assert!(v["steps"].is_string() && v.get("moves_in_one_and_not_the_other").is_none(), "{v}");
    }

    fn mixed(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(a, b)| a + b).collect()
    }

    /// A sine of `hz` as long as `like`, its peak at each time in seconds from `gain`.
    fn tone(like: &[f32], hz: f32, gain: impl Fn(f32) -> f32) -> Vec<f32> {
        let turns = |i: usize| (f64::from(hz) * i as f64 / f64::from(SR)).fract() as f32;
        (0..like.len()).map(|i| gain(i as f32 / SR as f32) * (std::f32::consts::TAU * turns(i)).sin()).collect()
    }

    #[tokio::test]
    async fn a_change_no_octave_shows_is_said_as_a_change_of_the_whole() {
        let b = Bench::new("outside");
        let x = note(110.0, 2.0, 0.0);
        let on = |t: f32| if t > 0.1 { 0.3 } else { 0.0 };
        b.save("a", &x);
        // The 145th harmonic of the note, so that it stays one note.
        b.save("whistle", &mixed(&x, &tone(&x, 15_950.0, on)));
        let (said, v) = b.told(json!({"sound": {"take": "whistle"}, "before": {"take": "a"}})).await;
        assert!(v["level"]["db"].as_f64().unwrap() > 5.0, "{v}");
        assert!(said.contains("dB louder as a whole, and that lies outside the octaves"), "{said}");
        // The fundamental of the lowest keys lies inside them.
        let low = note(32.7, 2.0, 0.0);
        b.save("low", &low);
        b.save("sub", &mixed(&low, &tone(&low, 32.7, on)));
        let (said, _) = b.told(json!({"sound": {"take": "sub"}, "before": {"take": "low"}})).await;
        assert!(said.contains("the 31.5 Hz octave up "), "{said}");
    }

    #[tokio::test]
    async fn a_side_that_starts_late_is_said_first_and_a_repeat_that_does_is_refused() {
        let b = Bench::new("late-start");
        let x: Vec<f32> = note(110.0, 4.0, 0.0).iter().enumerate().map(|(i, v)| v * (-(i as f32) / SR as f32).exp()).collect();
        b.save("a", &x);
        b.save("quiet", &scaled(&x, -6.0));
        b.save("cut", &x[SR as usize..]);
        let (said, _) = b.told(json!({"sound": {"take": "cut"}, "before": {"take": "a"}})).await;
        assert!(said.starts_with("The sound against the before: the sound was already sounding") && said.contains("may be different parts of the note"), "{said}");
        let e = b.refused(json!({"sound": {"take": "quiet"}, "before": {"take": "a"}, "repeats": ["cut"]})).await;
        assert!(e.contains("repeat 1 was already sounding at its first sample, and the before holds the start of its sound"), "{e}");
        b.save("again", &scaled(&x, 0.1));
        let (said, _) = b.told(json!({"sound": {"take": "quiet"}, "before": {"take": "a"}, "repeats": ["again"]})).await;
        assert!(said.contains("6.0 dB quieter with no change of tone"), "{said}");
    }

    #[tokio::test]
    async fn two_lengths_are_said_when_they_differ() {
        let b = Bench::new("lengths");
        let x = note(110.0, 6.0, 0.0);
        b.save("long", &x);
        b.save("same", &scaled(&x, 0.2));
        b.save("short", &x[..(2.1 * SR as f32) as usize]);
        let (said, v) = b.told(json!({"sound": {"take": "short"}, "before": {"take": "long"}})).await;
        assert!(said.contains("compared over the first 1.75 s only") && said.contains("the sound's recording lasts 2.0 s and the before's 6.0 s"), "{said}");
        assert_eq!(v["compared_s"], 1.75, "{v}");
        let (said, _) = b.told(json!({"sound": {"take": "same"}, "before": {"take": "long"}})).await;
        assert!(!said.contains("compared over"), "{said}");
    }

    #[tokio::test]
    async fn the_moves_the_sentence_counts_are_the_ones_listed() {
        let b = Bench::new("count");
        let x = note(110.0, 5.0, 0.0);
        b.save("a", &x);
        // On and off every half second: far more moves than are listed.
        b.save("gated", &x.iter().enumerate().map(|(i, v)| if (i * 2 / SR as usize) % 2 == 1 { v * 0.03 } else { *v }).collect::<Vec<_>>());
        let (said, v) = b.told(json!({"sound": {"take": "gated"}, "before": {"take": "a"}})).await;
        let moves = v["moves_in_one_and_not_the_other"].as_array().unwrap();
        assert!(moves.len() == MAX_MOVES && v["smaller_moves_left_out"].as_u64().unwrap() > 0, "{v}");
        let named = said.split("after the onset the ").nth(1).unwrap().split(" octave").next().unwrap().matches("Hz").count();
        assert!(said.contains(&format!("({} more listed)", MAX_MOVES - named)), "{named} named: {said}");
    }

    #[tokio::test]
    async fn a_move_the_repeats_make_too_is_listed_and_not_headlined() {
        let b = Bench::new("own-moves");
        let x = note(330.0, 4.0, 0.0);
        let save = |id: &str, from_s: f32, k: f32| b.save(id, &mixed(&x, &tone(&x, 55.0, |t| if t > from_s { k } else { 0.1 * k * 0.3 })));
        save("a", 9.0, 0.1);
        save("late", 2.6, 0.1);
        save("again", 2.6, 0.09);
        save("other", 1.6, 0.1);
        let ask = |repeats: Value| json!({"sound": {"take": "late"}, "before": {"take": "a"}, "repeats": repeats});
        let (said, v) = b.told(ask(json!(["again"]))).await;
        assert!(!said.contains("after the onset"), "{said}");
        assert_eq!(v["moves_in_one_and_not_the_other"][0]["verdict"], "not told apart: the repeats do it too", "{v}");
        let (said, v) = b.told(ask(json!(["other"]))).await;
        assert!(said.contains("2.50 s after the onset the 63 Hz octave rises by"), "{said}");
        assert!(v["moves_in_one_and_not_the_other"][0].get("verdict").is_none(), "{v}");
    }

    #[tokio::test]
    async fn what_limits_the_reading_is_warned_of() {
        let b = Bench::new("warnings");
        let warned = |v: &Value| v["warnings"].as_array().map_or(String::new(), |w| w.iter().map(|w| w.as_str().unwrap()).collect::<Vec<_>>().join(" | "));
        // At a low rate, so that a minute is read quickly.
        let slow = |id: &str, seconds: usize| {
            let x: Vec<f32> = (0..seconds * 4_000).map(|i| 0.1 * (std::f32::consts::TAU * (i % 40) as f32 / 40.0).sin()).collect();
            let recording = ps3300_audio::consent::Recording::local(ps3300_audio::consent::Source::Synth);
            wav::write_recording(&b.dir.join(format!("recordings/{id}.wav")), &x, 4_000, &recording).unwrap();
        };
        slow("minute", 60);
        slow("more", 61);
        let (said, v) = b.told(json!({"sound": {"take": "minute"}})).await;
        assert!(warned(&v).is_empty() && !said.contains("warnings"), "{v}");
        let (said, v) = b.told(json!({"sound": {"take": "more"}})).await;
        assert!(warned(&v).contains("60 s were read") && said.ends_with("Read the warnings in the figures first."), "{said} {v}");

        let x = note(110.0, 1.9, 0.0);
        let _w = b.hear(&[&x]);
        let (_, v) = b.told(json!({"sound": {"input": "synth", "seconds": 1.0}})).await;
        assert!(warned(&v).is_empty(), "{v}");
        b.hub.input(Role::Synth).unwrap().close();
        let (_, v) = b.told(json!({"sound": {"input": "synth", "seconds": 1.0}})).await;
        assert!(warned(&v).contains("the synth input is not delivering"), "{v}");

        let mut torn = x.clone();
        torn[40_000..40_010].fill(f32::NAN);
        torn[40_000] = f32::INFINITY;
        torn[40_001] = 101.0;
        b.save("torn", &torn);
        b.save("nothing", &vec![f32::NAN; SR as usize]);
        let (_, v) = b.told(json!({"sound": {"take": "torn"}})).await;
        assert!(warned(&v).contains("10 of 96000 samples are not a number"), "{v}");
        assert!(!warned(&v).contains("clipping"), "{v}");
        let e = b.refused(json!({"sound": {"take": "nothing"}})).await;
        assert!(e.contains("48000 of 48000 samples") && e.contains("the rest holds no sound"), "{e}");
    }

    #[tokio::test]
    async fn clipping_is_warned_on_each_source_and_only_in_the_selected_span() {
        let b = Bench::new("clipping");
        let line = 10f32.powf(ps3300_audio::analysis::CLIP_DBFS / 20.0);
        let mut clean = note(440.0, 0.9, 0.0);
        clean[20_000] = line.next_down();
        let mut clipped = clean.clone();
        clipped[20_000..20_008].fill(-1.0);
        let mut writer = b.hear(&[&clipped]);
        let (said, v) = b.told(json!({"sound": {"input": "synth", "seconds": 1}})).await;
        assert_eq!(v["peak_dbfs"], 0.0);
        assert!(v["warnings"][0].as_str().is_some_and(|w| w.starts_with("sound:") && w.contains("clipping") && w.contains("-0.5 dBFS")), "{said} {v}");
        assert!(said.ends_with("Read the warnings in the figures first."), "{said}");

        let mut edge = clean.clone();
        edge[20_000] = -line;
        b.save("edge", &edge);
        b.save("clean", &clean);
        b.save("clipped", &clipped);
        writer.push(&clean);
        let (_, v) = b.told(json!({
            "sound": {"input": "synth", "seconds": 1}, "before": {"take": "edge"}, "repeats": ["clean", "clipped"]
        })).await;
        let warnings = v["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 2, "{v}");
        for (warning, side) in warnings.iter().zip(["before:", "repeat 2:"]) {
            assert!(warning.as_str().is_some_and(|w| w.starts_with(side) && w.contains("clipping")), "{warning}");
        }
        let (_, v) = b.told(json!({"sound": {"take": "clipped", "start_s": 0.5}})).await;
        assert!(v.get("warnings").is_none(), "{v}");
    }

    #[tokio::test]
    async fn channels_that_cancel_and_a_rate_too_low_are_not_read_as_silence() {
        let b = Bench::new("channels");
        // These hand-built WAVs have no source tag.
        b.hub.agent_read_mic.set_from_window(true);
        let x = note(110.0, 1.0, 0.0);
        // A 32-bit float WAV of two channels, written by hand: hound is not a dependency here.
        let stereo = |id: &str, x: &[f32], right: f32, rate: u32| {
            let data: Vec<u8> = x.iter().flat_map(|v| [*v, v * right]).flat_map(f32::to_le_bytes).collect();
            let mut w = b"RIFF".to_vec();
            w.extend((36 + data.len() as u32).to_le_bytes());
            w.extend(b"WAVEfmt \x10\0\0\0\x03\0\x02\0");
            w.extend(rate.to_le_bytes());
            w.extend((rate * 8).to_le_bytes());
            w.extend(b"\x08\0\x20\0data");
            w.extend((data.len() as u32).to_le_bytes());
            w.extend(data);
            std::fs::write(b.dir.join(format!("recordings/{id}.wav")), w).unwrap();
        };
        stereo("against", &x, -0.99, SR);
        stereo("partly", &x, -0.5, SR);
        stereo("one-side", &x, 0.0, SR);
        stereo("slow", &x, 1.0, 50);
        let mut clipped = x.clone();
        clipped[20_000..20_008].fill(1.0);
        stereo("hidden-clip", &clipped, 0.0, SR);
        let (_, v) = b.told(json!({"sound": {"take": "hidden-clip"}})).await;
        assert_eq!(v["peak_dbfs"], -6.0);
        assert!(v["warnings"][0].as_str().is_some_and(|w| w.contains("channel 1") && w.contains("clipping")), "{v}");
        let e = b.refused(json!({"sound": {"take": "against"}})).await;
        assert!(e.contains("channels cancel") && e.contains("46 dB under channel 1"), "{e}");
        let (_, v) = b.told(json!({"sound": {"take": "partly"}})).await;
        assert!(v["warnings"][0].as_str().unwrap().contains("lies 12 dB under channel 1"), "{v}");
        let (_, v) = b.told(json!({"sound": {"take": "one-side"}})).await;
        assert!(v.get("warnings").is_none(), "{v}");
        let e = b.refused(json!({"sound": {"take": "slow"}})).await;
        assert!(e.contains("a sample rate of 50 Hz cannot be read"), "{e}");
    }

    #[tokio::test]
    async fn repeats_mark_what_is_inside_their_spread() {
        let b = Bench::new("repeats");
        for (id, top_db) in [("a", 0.0), ("a2", 1.8), ("a3", -0.4), ("after", 1.5), ("bright", 9.0)] {
            b.save(id, &note(110.0, 2.0, top_db));
        }
        let (said, v) = b.told(json!({"sound": {"take": "after"}, "before": {"take": "a"}, "repeats": ["a2", "a3"]})).await;
        assert!(said.contains("no octave's change can be told apart from the wobble of the repeats") && said.contains("2 repeats"), "{said}");
        let top = &octave(&v, "8 kHz")["as_recorded"];
        assert_eq!((top["db"].as_f64(), top["wobble_db"].as_f64(), top["verdict"].as_str()), (Some(1.5), Some(2.2), Some("not told apart")), "{v}");
        let (said, v) = b.told(json!({"sound": {"take": "bright"}, "before": {"take": "a"}, "repeats": ["a2", "a3"]})).await;
        assert!(said.contains("the 8 kHz octave up 9.0 dB"), "{said}");
        assert_eq!(octave(&v, "8 kHz")["as_recorded"]["verdict"], "outside the wobble");
        for (repeats, why) in [(json!(["a"]), "already reads"), (json!(["a2", "a2"]), "already reads"), (json!(["after"]), "already reads")] {
            let e = b.refused(json!({"sound": {"take": "after"}, "before": {"take": "a"}, "repeats": repeats})).await;
            assert!(e.contains(why), "{e}");
        }
    }

    #[tokio::test]
    async fn two_different_notes_are_refused_and_both_are_named() {
        let b = Bench::new("notes");
        b.save("low", &note(110.0, 1.0, 0.0));
        b.save("high", &note(130.81, 1.0, 0.0));
        let e = b.refused(json!({"sound": {"take": "high"}, "before": {"take": "low"}})).await;
        assert!(e.contains("before holds A2 ") && e.contains("sound holds C3 "), "{e}");
        let e = b.refused(json!({"sound": {"take": "low", "seconds": 0.8}, "before": {"take": "low"}, "repeats": ["high"]})).await;
        assert!(e.contains("repeat 1 holds C3 "), "{e}");
        // A chord on one side: compared, and said not to be checked.
        let chord: Vec<f32> = note(110.0, 1.0, 0.0).iter().zip(note(130.81, 1.0, 0.0)).map(|(a, b)| a + b).collect();
        b.save("chord", &chord);
        let (said, _) = b.told(json!({"sound": {"take": "chord"}, "before": {"take": "low"}})).await;
        assert!(said.contains("notes not checked"), "{said}");
        // A panel an octave down brought in under the same key is compared, and said.
        let x = note(110.0, 1.0, 0.0);
        b.save("lower", &mixed(&x, &note(55.0, 1.0, 0.0)));
        let (said, _) = b.told(json!({"sound": {"take": "lower"}, "before": {"take": "low"}})).await;
        assert!(said.contains("the 63 Hz octave up") && said.contains("the lowest note is an octave lower, A2 +0 cents before and A1 +0 cents after"), "{said}");
        // A repeat of the before has no such panel.
        let e = b.refused(json!({"sound": {"take": "low", "seconds": 0.8}, "before": {"take": "low"}, "repeats": ["lower"]})).await;
        assert!(e.contains("repeat 1 holds A1 "), "{e}");
    }

    #[tokio::test]
    async fn every_saved_side_requires_current_microphone_permission() {
        let b = Bench::new("private-sides");
        let x = note(110.0, 1.0, 0.0);
        let write = |id: &str, source| {
            let recording = ps3300_audio::consent::Recording::local(source);
            wav::write_recording(&b.dir.join(format!("recordings/{id}.wav")), &x, SR, &recording).unwrap();
        };
        use ps3300_audio::consent::Source;
        write("instrument", Source::Synth);
        write("mic", Source::Microphone);
        write("unknown", Source::Unclassified);
        b.hub.agent_read_mic.set_from_window(false);
        b.told(json!({"sound":{"take":"instrument"}})).await;
        for name in ["mic", "unknown"] {
            for args in [
                json!({"sound":{"take":name}}),
                json!({"sound":{"take":"instrument"}, "before":{"take":name}}),
                json!({"sound":{"take":"instrument"}, "before":{"take":"instrument"}, "repeats":[name]}),
            ] {
                let denied = b.ask(args.clone()).await;
                assert!(denied.is_error == Some(true) && text(&denied, 0).contains("permission"), "{args}");
                b.hub.agent_read_mic.set_from_window(true);
                b.told(args.clone()).await;
                b.hub.agent_read_mic.set_from_window(false);
                assert_eq!(b.ask(args).await.is_error, Some(true));
            }
            for (tool, mut args) in [
                ("listen", json!({"sound":{"take":"instrument"}, "before":{"take":"instrument"}, "repeats":[name]})),
                ("render_take", json!({"take":name})),
            ] {
                b.hub.agent_read_mic.set_from_window(true);
                b.s.approve_tool_inputs(tool, args.as_object_mut().unwrap()).unwrap();
                b.hub.agent_read_mic.set_from_window(false);
                let reason = b.s.approve_tool_inputs(tool, args.as_object_mut().unwrap()).unwrap_err();
                assert!(reason.contains("permission"), "{tool}: {reason}");
            }
        }
    }

    #[tokio::test]
    async fn a_path_outside_the_jail_is_refused() {
        let b = Bench::new("jail");
        wav::write_mono(&b.dir.join("secret.wav"), &note(110.0, 1.0, 0.0), SR).unwrap();
        b.save("a", &note(110.0, 1.0, 0.0));
        let outside = b.dir.join("secret.wav").display().to_string();
        for take in ["../secret", outside.as_str()] {
            for ask in [
                json!({"sound": {"take": take}}),
                json!({"sound": {"take": "a"}, "before": {"take": take}}),
                json!({"sound": {"take": "a", "seconds": 0.5}, "before": {"take": "a"}, "repeats": [take]}),
            ] {
                let e = b.refused(ask).await;
                assert!(e.contains("outside the allowed directories"), "{e}");
            }
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(b.dir.join("secret.wav"), b.dir.join("recordings/link.wav")).unwrap();
            let e = b.refused(json!({"sound": {"take": "link"}})).await;
            assert!(e.contains("outside the allowed directories"), "{e}");
        }
    }

    #[tokio::test]
    async fn two_stretches_of_the_last_minute_are_compared_and_one_that_is_gone_is_refused() {
        let b = Bench::new("hub");
        let x = note(110.0, 1.9, 0.0);
        let _w = b.hear(&[&x, &scaled(&x, -6.0)]);
        let (said, v) = b.told(json!({"sound": {"input": "synth", "seconds": 2.0}, "before": {"input": "synth", "ago_s": 4.0, "seconds": 2.0}})).await;
        assert!(said.contains("6.0 dB quieter with no change of tone"), "{said}");
        assert_eq!(v["before"]["seconds"], 2.0, "{v}");
        let e = b.refused(json!({"sound": {"input": "synth", "seconds": 2.0}, "before": {"input": "synth", "ago_s": 9.0, "seconds": 2.0}})).await;
        assert!(e.contains("no longer has the sound from 9 s ago") && e.contains("began 4.0 s ago"), "{e}");
        // A minute on, the ring has written over the first of it.
        let long = vec![0.01; 61 * SR as usize];
        let _w = b.hear(&[&x, &long]);
        let e = b.refused(json!({"sound": {"input": "synth", "ago_s": 62.0, "seconds": 1.0}})).await;
        assert!(e.contains("began 60.0 s ago") && e.contains("capture_last"), "{e}");
    }

    #[tokio::test]
    async fn a_call_that_asks_for_nothing_readable_is_refused() {
        let b = Bench::new("asks");
        b.save("a", &note(110.0, 1.0, 0.0));
        for (ask, why) in [
            (json!({"sound": {}}), "give take"),
            (json!({"sound": {"take": "a", "input": "synth"}}), "not both"),
            (json!({"sound": {"take": "a", "ago_s": 3.0}}), "takes start_s"),
            (json!({"sound": {"input": "synth", "start_s": 3.0}}), "takes ago_s"),
            (json!({"sound": {"input": "line"}}), "is not \"synth\" or \"mic\""),
            (json!({"sound": {"input": "mic"}}), "no mic input open"),
            (json!({"sound": {"input": "synth", "ago_s": 2.0, "seconds": 3.0}}), "not over yet"),
            (json!({"sound": {"take": "a", "seconds": 61.0}}), "outside 0.1 to 60"),
            (json!({"sound": {"take": "a", "start_s": 5.0}}), "is empty"),
            (json!({"sound": {"take": "a"}, "repeats": ["b"]}), "give before too"),
            (json!({"sound": {"take": "nowhere"}}), "nowhere"),
        ] {
            let e = b.refused(ask.clone()).await;
            assert!(e.contains(why), "{ask}: {e}");
        }
    }
}
