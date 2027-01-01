//! One sound out of two: the strike of a tap, and then the texture of another sound for as long as the
//! key is down.
//!
//! [`weave`] takes two phrase files that `crate::play_sound` made and writes a third. Nothing is fitted
//! again, and neither recording is needed.
//!
//! - LEFT and CENTER play the tap's two strongest tones. They strike and fall as the tap does, down to
//!   [`TONES_UNDER_DB`] under the strike, and stay there, so that a pitch played or hummed can be heard.
//! - RIGHT plays the texture's noise through its moving resonators, [`TEXTURE_UNDER_DB`] under the strike
//!   at its loudest.
//! - The hold and the release are the texture's. After the lift the tones fall as it does. A key let go
//!   while the tap still falls plays that out first ([`KeyedSound::settles_at`]).
//!
//! Another key moves the two tones with their low-pass and leaves the noise where it was planned
//! ([`KeyedSound::right_is_noise`]). LEFT's key is the player's, so LEFT can only be bent by COARSE and
//! FINE. Each tone is put on the key nearest its pitch, which leaves them free for a gesture. A tone over
//! the top key is bent up to, and has that much less left for one.

use crate::cc::{NOTE_MAX, NOTE_MIN};
use crate::codec::OctaveFootage;
use crate::phrase::{
    CenterFrames, Hold, KeyedSound, MAX_FRAMES, NoiseFrames, PHRASE_FORMAT, PHRASE_VERSION, Phrase, PhraseFile, PhraseFrames, PhraseLaws,
    VoiceFrames,
};
use crate::play_sound::{HOME, LEFT_RELEASE, RIGHT_DB, Tuned, footage_st, levels_db, midi};
use crate::semantic::SemanticPatch;

#[cfg(test)]
mod made;
#[cfg(test)]
mod tests;

/// How far under the louder one's strike both tones stand while a key is down, dB. A choice and no
/// measurement: the blow is over by then, and a hummed line still moves something about as loud as the
/// breath round it.
pub const TONES_UNDER_DB: f64 = 14.0;
/// How far under the strike the texture is at its loudest, dB. A choice too: over the tones that stand,
/// and far enough under the blow to leave it its edge.
pub const TEXTURE_UNDER_DB: f64 = 10.0;

/// What the name of a woven sound ends in, as a struck one's ends in "struck".
pub const WAY: &str = "woven";

/// The name of the texture that comes with the app.
pub const BREATH: &str = "breath";
/// The noise of `made.rs` that goes in and out, fitted on RIGHT alone (`examples/one_breath.rs`).
const BREATH_FILE: &str = include_str!("phrases/Breath.phrase.json");

const LEFT: usize = 0;
const CENTER: usize = 1;
const RIGHT: usize = 2;
/// The key CENTER's tone is put near, as `play_sound` does.
const CENTER_HOME: u8 = 70;
/// A level no panel is heard at, dBFS.
const SILENT_DB: f64 = -100.0;

/// The breath that comes with the app.
pub fn breath() -> PhraseFile {
    serde_json::from_str(BREATH_FILE).expect("the app's own breath is part of the program")
}

/// One of the tap's tones, with the volumes it takes on LEFT or CENTER.
struct Tone {
    /// The panel the tap has it on.
    panel: usize,
    hz: f64,
    corner_hz: f64,
    volume: Vec<u8>,
}

/// The tone panel `p` plays in a struck file.
fn tone(file: &PhraseFile, panel: usize) -> Option<Tone> {
    let patch = &SemanticPatch::from_hardware(&Default::default()).applied(&file.patch).panels[panel];
    let first = |v: &[Option<f64>]| v.iter().flatten().next().copied();
    let sounds = |key: i16, scale, bend: f64| Some(Tuned { scale, key: u8::try_from(key).ok()? }.sounds(bend));
    let f = &file.frames;
    let (hz, corner_hz, volume) = match panel {
        LEFT => (sounds(file.key.into(), patch.scale, first(&f.left.bend)?)?, first(&f.left.corner_hz)?, f.left.volume.clone()),
        CENTER => {
            let key = i16::from(file.key) + i16::from(file.keyed.center_interval);
            (sounds(key, patch.scale, first(&f.center.bend)?)?, first(&f.center.corner_hz)?, f.center.volume.clone())
        }
        // RIGHT's tone is tuned by its patch, and is quieter than the others at the same volume.
        _ => {
            let n = file.noises.first()?;
            let bend = f64::from(patch.coarse_semitones) + f64::from(patch.fine_cents) / 100.0;
            let volume = f.right.volume.iter().map(|&v| moved(&file.laws, v, RIGHT_DB)).collect();
            (sounds(n.keys[0].into(), n.scale, bend)?, file.laws.corner_hz(CENTER, patch.cutoff.into(), n.keys[0]), volume)
        }
    };
    Some(Tone { panel, hz, corner_hz, volume })
}

/// The tap's two loudest tones, the lower one first.
fn strongest(tap: &PhraseFile) -> Vec<Tone> {
    let tones = (0..3).filter(|&p| p != RIGHT || tap.keyed.right_is_a_tone());
    let mut found: Vec<(f64, usize)> = tones.map(|p| (most(&levels_db(tap, &[p])), p)).filter(|t| t.0 > SILENT_DB).collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut tones: Vec<Tone> = found.iter().take(2).filter_map(|t| tone(tap, t.1)).collect();
    tones.sort_by(|a, b| a.hz.total_cmp(&b.hz));
    tones
}

fn most(levels: &[f64]) -> f64 {
    levels.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}

fn loudest(levels: &[f64]) -> usize {
    let top = most(levels);
    levels.iter().position(|v| *v == top).unwrap_or(0)
}

/// A mixer value moved by `db`. Shut stays shut.
fn moved(laws: &PhraseLaws, volume: u8, db: f64) -> u8 {
    if volume == 0 { 0 } else { laws.volume_moved(volume.into(), db) as u8 }
}

/// The key nearest `near` that sounds `hz` with half a semitone of tuning or less. Past an end of the
/// keyboard it is the last key, bent the rest of the way as the struck fit does: 5000 Hz, the highest
/// tone that fit takes, is 3.1 semitones over the top.
fn on_a_key(hz: f64, near: u8) -> Tuned {
    let key = |scale| (midi(hz) - footage_st(scale)).round().clamp(NOTE_MIN.into(), NOTE_MAX.into());
    let cost = |scale: &OctaveFootage| {
        let bent = (midi(hz) - footage_st(*scale) - key(*scale)).abs();
        // No two keys are as far apart as this makes a semitone.
        (key(*scale) - f64::from(near)).abs() + if bent > 0.5 { 100.0 * bent } else { 0.0 }
    };
    let all = [OctaveFootage::Ft8, OctaveFootage::Ft4, OctaveFootage::Ft2];
    let scale = all.into_iter().fold(OctaveFootage::Ft16, |best, scale| if cost(&scale) < cost(&best) { scale } else { best });
    Tuned { scale, key: key(scale) as u8 }
}

/// Whether two files go by the same measurements in what the woven one takes from both: the mixer and
/// RIGHT's resonators. A number read back from a file may differ in its last bit.
fn same_laws(a: &PhraseLaws, b: &PhraseLaws) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() <= 1e-6 * x.abs().max(1.0);
    (0..=127u8).all(|v| near(a.volume_db(v.into()), b.volume_db(v.into())) && (0..3).all(|band| near(a.resonator_hz(RIGHT, band, v), b.resonator_hz(RIGHT, band, v))))
}

/// The strike of `tap`, a struck file, on `texture`, a breathed one.
pub fn weave(tap: &PhraseFile, texture: &PhraseFile) -> Result<PhraseFile, String> {
    for (what, file) in [("the tap", tap), ("the texture", texture)] {
        Phrase::new("woven", file.clone()).map_err(|e| format!("{what}: {e}"))?;
    }
    if !tap.keyed.partials {
        return Err("the tap has to be a struck sound, whose tones go with the key".into());
    }
    if !same_laws(&tap.laws, &texture.laws) {
        return Err("the two were planned with the measurements of two synths".into());
    }
    let Hold { from, to, release_from } =
        texture.keyed.hold.ok_or("the texture dies away by itself, so nothing of it is left to hold. Choose a sound that goes on")?;
    let hiss = levels_db(texture, &[RIGHT]);
    if texture.keyed.right_is_a_tone() || most(&hiss[from..to]) <= SILENT_DB {
        return Err("the texture makes no noise on RIGHT".into());
    }
    let laws = &tap.laws;
    let tones = strongest(tap);
    let low = tones.first().ok_or("the tap has no tone to strike")?;
    let left = on_a_key(low.hz, HOME);
    let center = tones.get(1).map(|t| (on_a_key(t.hz, CENTER_HOME), t));

    // The strike is where the two are loudest together. From there each falls to where it stands, which
    // is one level for both: as far under its own strike, the softer one is lost in the texture. One that
    // was struck softer than that stays as it was.
    let strike = levels_db(tap, &tones.iter().map(|t| t.panel).collect::<Vec<_>>());
    let struck_at = loudest(&strike);
    let struck: Vec<f64> = tones.iter().map(|t| levels_db(tap, &[t.panel])[struck_at]).collect();
    let falls_by = |db: f64| (most(&struck) - TONES_UNDER_DB - db).min(0.0);
    let stand: Vec<u8> = tones.iter().zip(&struck).map(|(t, &db)| moved(laws, t.volume[struck_at], falls_by(db))).collect();
    let falls = |i: usize| tones.iter().zip(&stand).any(|(t, s)| t.volume[i] > *s);
    let settled = (struck_at..strike.len()).rev().find(|&i| falls(i)).unwrap_or(struck_at) + 1;

    // The texture goes round once more for as long as the tap still falls. Inside the hold nothing may
    // fall, or it would be struck again at every round.
    let more = settled.saturating_sub(from).div_ceil(to - from);
    let by = more * (to - from);
    let order: Vec<usize> = (0..to).chain((0..more).flat_map(|_| from..to)).chain(release_from..hiss.len()).collect();
    let n = order.len();
    if n > MAX_FRAMES {
        return Err(format!("it comes to {n} frames, and a phrase has {MAX_FRAMES} at most"));
    }
    let hold = Hold { from: from + by, to: to + by, release_from: to + by };

    // After the lift the tones die away with the texture, from its loudest frame there on.
    let end = &hiss[release_from..];
    let dies_from = hold.release_from + loudest(end);
    let volumes = |tone: Option<(&Tone, &u8)>| -> Vec<u8> {
        let Some((t, &stand)) = tone else { return vec![0; n] };
        let own = |i: usize| t.volume.get(i).copied().unwrap_or(0);
        let at = |i: usize| match i {
            _ if i <= struck_at => own(i),
            _ if i < hold.release_from => own(i).max(stand),
            _ if i < dies_from => stand,
            _ => moved(laws, stand, (hiss[order[i]] - most(end)).max(SILENT_DB)),
        };
        (0..n).map(at).collect()
    };
    let mut rows = tones.iter().zip(&stand);
    let volumes = [volumes(rows.next()), volumes(rows.next())];

    let mut patch = tap.patch.clone();
    patch.panel_3.clone_from(&texture.patch.panel_3);
    patch.panel_mut(LEFT).scale = Some(left.scale);
    patch.panel_mut(LEFT).em_release = Some(LEFT_RELEASE);
    if let Some((at, _)) = &center {
        patch.panel_mut(CENTER).scale = Some(at.scale);
    }
    let [left_volume, center_volume] = volumes;
    let bend = |tone: Option<(&Tuned, &Tone)>| vec![tone.map(|(at, t)| at.bend(t.hz)); n];
    let corner = |tone: Option<&Tone>| vec![tone.map(|t| t.corner_hz.round()); n];
    let high = center.as_ref().map(|(at, t)| (at, *t));
    let noise = &texture.frames.right;
    let quieter = most(&strike) - TEXTURE_UNDER_DB - most(&hiss);
    let woven = PhraseFile {
        format: PHRASE_FORMAT.into(),
        version: PHRASE_VERSION,
        says: format!("Your sound's strike, then {} for as long as you hold the key", if *texture == breath() { "a breath" } else { "the other sound" }),
        made_by: format!("weave: {}; {}", tap.made_by, texture.made_by),
        patch,
        key: left.key,
        laws: laws.clone(),
        noises: texture.noises.clone(),
        frames: PhraseFrames {
            class: vec![1; n],
            left: VoiceFrames { volume: left_volume, bend: bend(Some((&left, low))), bands: vec![Some([64; 3]); n], corner_hz: corner(Some(low)) },
            center: CenterFrames {
                volume: center_volume,
                mode: vec![u8::from(high.is_some()); n],
                bend: bend(high),
                bands: vec![high.map(|_| [64; 3]); n],
                corner_hz: corner(high.map(|h| h.1)),
            },
            right: NoiseFrames {
                volume: order.iter().map(|&i| moved(laws, noise.volume[i], quieter)).collect(),
                noise: order.iter().map(|&i| noise.noise[i]).collect(),
                shaped: order.iter().map(|&i| noise.shaped[i]).collect(),
                bands: order.iter().map(|&i| noise.bands[i]).collect(),
            },
        },
        keyed: KeyedSound {
            hold: Some(hold),
            rings: false,
            center_interval: high.map_or(0, |(at, _)| (i16::from(at.key) - i16::from(left.key)) as i8),
            partials: true,
            right_is_noise: true,
            settles_at: settled,
        },
    };
    Phrase::new("woven", woven.clone())?;
    Ok(woven)
}
