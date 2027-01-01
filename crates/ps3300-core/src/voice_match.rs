//! Match: the settings whose sound is nearest a voice's spectrum, found again on every tick.
//!
//! The talkbox puts three formants on three resonators and repeats them on every panel. Here the
//! three panels are one instrument of nine resonators, three filters and three volumes. `panel_db`
//! predicts what a panel does to a sawtooth at those settings, fitted to this synth, and
//! `VoiceMatch` searches for the settings whose prediction is closest to the voice's spectral
//! envelope: two damped least-squares steps a tick from where the last tick left off, or from the
//! nearest of 96 vowels solved beforehand when one of them is already clearly closer.
//!
//! The method and the figures are in reference/measured-response.md, "Match".

use crate::curves;
use std::sync::OnceLock;

/// Points of the spectral envelope, evenly spaced in octaves between the ends of `ENVELOPE_HZ`:
/// `LiveVoiceFrame::envelope_db` in ps3300-audio reads the same ones.
pub const ENVELOPE_POINTS: usize = 28;
pub const ENVELOPE_HZ: (f64, f64) = (200.0, 7000.0);
/// One spectral envelope, dB at each point.
pub type Envelope = [f32; ENVELOPE_POINTS];

/// Levels further than this under an envelope's peak count as this far under it, dB.
const FLOOR_DB: f64 = -35.0;
/// The key the panel response was fitted on, C3. The resonators stay put from key to key and the
/// filter tracks it, so the cutoff found is moved to the key sounding (`Matched::cutoff_on`).
const FITTED_KEY: u8 = 48;
/// The numbers searched for: three resonators, a volume and a cutoff on each panel.
const KNOBS: usize = 15;
const PER_PANEL: usize = 5;
/// The ends of a panel's numbers: resonator knobs, volume in dB, cutoff knob. The search runs in
/// the logit of each, so none can leave its range.
const LOW: [f64; PER_PANEL] = [0.12, 0.12, 0.12, -30.0, 0.3];
const HIGH: [f64; PER_PANEL] = [1.0, 1.0, 1.0, 0.0, 1.0];
/// How far the logit goes either side of the middle: past 3 a knob is within 5% of its end.
const MOST: f64 = 3.0;
/// Search steps a tick.
const STEPS: usize = 2;
/// The search's damping where it starts from a new place.
const FIRST_DAMPING: f64 = 0.01;
/// What a move of 1 in the logit costs against the spectrum's error, dB: it slows the knobs on a
/// steady vowel. On held notes under 160 Hz they still move 0.25 CCs a tick (21 takes, in the model).
const HOLD: f64 = 2.0;
/// A solved vowel takes over when it is nearer than the last settings by this, dB. Over 22 takes,
/// `HOLD` 2 and this at 2 against 0.3 and 1: the resonators moved 0.58 CCs a tick for 1.17, jumped
/// together half as often, and stood 2.79 dB from the voice for 2.64 (2026-12-18).
const JUMP_DB: f64 = 2.0;

/// The 96 solved vowels: for each panel reso_1 to reso_3 and cutoff as CCs, and the volume in
/// tenths of a dB. Solved from 4984 plainly sung notes of VocalSet's odd-numbered singers, each as
/// sung and as pushed, and thinned by `solve`; `tests/vowel_table.rs` in ps3300-mcp makes the file
/// again from the recordings and says which it reads (2026-12-31). Figures in this file dated
/// earlier, and the one at `HOLD`, were read with the table before it.
const VOWELS: &str = include_str!("voice_match_vowels.json");

/// The envelope's points, Hz.
pub fn envelope_hz() -> &'static [f64; ENVELOPE_POINTS] {
    static HZ: OnceLock<[f64; ENVELOPE_POINTS]> = OnceLock::new();
    HZ.get_or_init(|| {
        let (lo, hi) = ENVELOPE_HZ;
        std::array::from_fn(|i| lo * (hi / lo).powf(i as f64 / (ENVELOPE_POINTS - 1) as f64))
    })
}

/// Complex arithmetic for the response, as (real, imaginary).
fn over(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let n = b.0 * b.0 + b.1 * b.1;
    ((a.0 * b.0 + a.1 * b.1) / n, (a.1 * b.0 - a.0 * b.1) / n)
}

/// Centre in Hz for the continuous three-panel voice solver. The stand-alone
/// dial calibration describes a different experiment.
pub fn resonator_hz(band: usize, knob: f64) -> f64 {
    10f64.powf(resonator_log_hz(band, knob))
}

fn resonator_log_hz(band: usize, knob: f64) -> f64 {
    [1.8462, 1.8421, 1.8389][band] + 2.2044 * knob - 0.029968 * knob * knob
}

/// What one panel sounds at each point, as power: a sawtooth, falling 6 dB an octave, through
/// three band-passes taken away from a dry path and a two-pole low-pass. `knobs` are reso_1 to
/// reso_3, the volume in dB and the cutoff. RESONANCE INT stands at 1.0 and PEAK at 0.
///
/// Fitted on LEFT at C3 to 195 random settings, 110 harmonics each, and tried on 195 others it had
/// not seen: 1.4 dB rms, half the harmonics within 0.6 dB (2026-12-18).
fn panel_power(knobs: &[f64; PER_PANEL]) -> [f64; ENVELOPE_POINTS] {
    const LOG_Q: [f64; 3] = [1.504, 1.393, 1.4376];
    const LOG_GAIN: [f64; 3] = [0.0, -0.037124, 0.015306];
    const DRY: f64 = 0.17123;
    const WET: f64 = -1.8588;
    // Of each resonator: its centre, Hz, one over its Q, and its gain.
    let bands: [(f64, f64, f64); 3] = std::array::from_fn(|k| {
        let r = knobs[k];
        let log_hz = resonator_log_hz(k, r);
        let q = (LOG_Q[k] - 0.017315 * (log_hz - 3.0)).exp();
        (10f64.powf(log_hz), 1.0 / q, LOG_GAIN[k].exp())
    });
    let c = knobs[4];
    let corner = 10f64.powf(0.81845 + 7.7626 * c - 8.4595 * c * c + 4.667 * c * c * c);
    let damp = (-0.052165f64).exp();
    let level = 10f64.powf(knobs[3] / 10.0);
    std::array::from_fn(|i| {
        let hz = envelope_hz()[i];
        let mut sum = (DRY, 0.0);
        for (at, damp, gain) in bands {
            let w = hz / at;
            let b = over((0.0, w * damp), (1.0 - w * w, w * damp));
            sum.0 += WET * gain * b.0;
            sum.1 += WET * gain * b.1;
        }
        let x = hz / corner;
        let low = (1.0 - x * x).powi(2) + (x * damp).powi(2);
        let source = (ENVELOPE_HZ.0 / hz).powi(2);
        level * source * (sum.0 * sum.0 + sum.1 * sum.1) / low
    })
}

/// An envelope as the match compares it: floored `FLOOR_DB` under its peak and about its own mean,
/// so loudness does not count.
fn shape(db: [f64; ENVELOPE_POINTS]) -> [f64; ENVELOPE_POINTS] {
    let peak = db.iter().copied().fold(f64::MIN, f64::max);
    let held = db.map(|v| (v - peak).max(FLOOR_DB));
    let mean = held.iter().sum::<f64>() / ENVELOPE_POINTS as f64;
    held.map(|v| v - mean)
}

fn rms(a: &[f64; ENVELOPE_POINTS], b: &[f64; ENVELOPE_POINTS]) -> f64 {
    (a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>() / ENVELOPE_POINTS as f64).sqrt()
}

/// Panel `p`'s knobs out of the logits.
fn panel_knobs(u: &[f64; KNOBS], p: usize) -> [f64; PER_PANEL] {
    std::array::from_fn(|k| LOW[k] + (HIGH[k] - LOW[k]) / (1.0 + (-u[p * PER_PANEL + k]).exp()))
}

fn panels(u: &[f64; KNOBS]) -> [[f64; ENVELOPE_POINTS]; 3] {
    std::array::from_fn(|p| panel_power(&panel_knobs(u, p)))
}

/// The shape three panels make together, their powers added.
fn together(p: &[[f64; ENVELOPE_POINTS]; 3]) -> [f64; ENVELOPE_POINTS] {
    shape(std::array::from_fn(|i| 10.0 * (p[0][i] + p[1][i] + p[2][i] + 1e-12).log10()))
}

/// A solved vowel as logits, and the shape it makes.
type Vowel = ([f64; KNOBS], [f64; ENVELOPE_POINTS]);

/// A row of the table, read.
fn vowel_of(row: &[i32; KNOBS]) -> Vowel {
    let u = std::array::from_fn(|i| {
        // A row holds the cutoff before the volume.
        let (k, v) = match i % PER_PANEL {
            3 => (3, f64::from(row[i + 1]) / 10.0),
            4 => (4, f64::from(row[i - 1]) / 127.0),
            k => (k, f64::from(row[i]) / 127.0),
        };
        let t = ((v - LOW[k]) / (HIGH[k] - LOW[k])).clamp(0.001, 0.999);
        (t / (1.0 - t)).ln().clamp(-MOST, MOST)
    });
    (u, together(&panels(&u)))
}

/// The table's vowels.
fn vowels() -> &'static [Vowel] {
    static V: OnceLock<Vec<Vowel>> = OnceLock::new();
    V.get_or_init(|| {
        let rows: Vec<[i32; KNOBS]> = serde_json::from_str(VOWELS).unwrap_or_default();
        rows.iter().map(vowel_of).collect()
    })
}

/// `a` x = `b` for a symmetric positive `a`, by Cholesky; None when it is not positive.
fn solve(mut a: [[f64; KNOBS]; KNOBS], mut b: [f64; KNOBS]) -> Option<[f64; KNOBS]> {
    for i in 0..KNOBS {
        for j in 0..=i {
            let s = a[i][j] - (0..j).map(|k| a[i][k] * a[j][k]).sum::<f64>();
            if i == j {
                if s <= 0.0 {
                    return None;
                }
                a[i][i] = s.sqrt();
            } else {
                a[i][j] = s / a[j][j];
            }
        }
    }
    for i in 0..KNOBS {
        b[i] = (b[i] - (0..i).map(|k| a[i][k] * b[k]).sum::<f64>()) / a[i][i];
    }
    for i in (0..KNOBS).rev() {
        b[i] = (b[i] - (i + 1..KNOBS).map(|k| a[k][i] * b[k]).sum::<f64>()) / a[i][i];
    }
    Some(b)
}

/// The settings of one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matched {
    /// reso_1 to reso_3 on each panel, knob units.
    pub reso: [[f64; 3]; 3],
    /// Each panel's cutoff on C3, knob units.
    cutoff: [f64; 3],
    /// Each panel's level under the loudest, dB.
    pub under_db: [f64; 3],
    /// How far the prediction stands from the voice, dB rms over the envelope.
    pub error_db: f64,
}

impl Matched {
    /// Panel `p`'s cutoff knob where `key` is the one sounding: the frequency found on C3, through
    /// the measured curves of both keys.
    pub fn cutoff_on(&self, p: usize, key: u8) -> f64 {
        moved_to(key, self.cutoff[p], FITTED_KEY)
    }
}

/// The cutoff knob that is on `key` what `knob` is on `from`.
fn moved_to(key: u8, knob: f64, from: u8) -> f64 {
    if key == from {
        return knob;
    }
    curves::cutoff_on_key(key).inverse(curves::cutoff_on_key(from).forward(knob).value).knob
}

/// Where the low band ends and the high one begins, Hz: 12, 8 and 8 of the envelope's points.
pub const BAND_EDGES_HZ: [f64; 2] = [900.0, 2600.0];
/// The middle of each band's dial, dB, and the whole travel of all three.
///
/// Read over VocalSet and GTSinger, singing and speech, by `tests/match_bands.rs` in ps3300-mcp:
/// 10,504 takes, at most 12 s of each, 6.5 million ticks with a pitched voice. The voice's band stood
/// inside its travel on at least 99.8% of them, and the synth's, as sent, on 100.00%. Nine ticks in
/// ten lie within 9.9 dB in LOW, 14.4 in MIDDLE and 8.8 in HIGH, so a dial moves over a good part of
/// its scale. The same held on 576 of the takes tilted 3 and 6 dB an octave darker, for a microphone
/// darker than theirs.
///
/// Voice and synth stood 0.5 to 0.8 dB apart at the median and at most 3.0 on 95% of the ticks, where
/// [`MatchHeard::error_db`] read 2.9 to 3.5 at the median: most of what is not matched is inside a
/// band, which its mean does not show (2026-12-23).
pub const BAND_MIDDLES_DB: [f32; 3] = [11.0, -3.0, -11.5];
pub const BAND_TRAVEL_DB: f32 = 24.0;

/// The means of `shape` under, between and over [`BAND_EDGES_HZ`], dB about the mean of the whole.
fn bands(shape: &[f64; ENVELOPE_POINTS]) -> [f32; 3] {
    let (mut sum, mut points) = ([0.0; 3], [0.0; 3]);
    for (hz, db) in envelope_hz().iter().zip(shape) {
        let band = BAND_EDGES_HZ.iter().filter(|edge| hz >= edge).count();
        sum[band] += db;
        points[band] += 1.0;
    }
    std::array::from_fn(|b| (sum[b] / points[b]) as f32)
}

/// The voice of one tick and the search's answer to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchHeard {
    /// The voice's three bands, low to high: dB about its own mean, so loudness does not count.
    pub voice: [f32; 3],
    /// The same of the settings found for it, as the model of the panels has them. This is what is
    /// wanted; what went to the synth is [`MatchSent::bands`].
    pub answer: [f32; 3],
    /// How far the answer stands from the voice, dB rms over the whole envelope.
    pub error_db: f32,
}

/// What Match's panels are set to: the patch a tick found, with the CCs that tick wrote on it. The
/// CCs go out at the sender's next tick, or a later one when it has more to send than it may.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchSent {
    /// The bands of the sound the model gives for these settings, as [`MatchHeard::voice`] has the
    /// voice's. It is worked out and not heard: a patch with RESONANCE INT or PEAK moved off Match's
    /// setup sounds otherwise. None while no panel is up.
    pub bands: Option<[f32; 3]>,
    /// The three resonator knobs of LEFT, CENTER and RIGHT, 0 to 1.
    pub resonators: [[f32; 3]; 3],
    /// A panel that is up has a note held. A note let go is still heard for its release, and is not
    /// counted.
    pub sounds: bool,
}

/// One tick of Match, to be shown: the voice, the answer and what was sent for it. A voice and a
/// synth from two ticks would show a gap that is not there, so they are never read apart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchLook {
    /// The run's tick, from 1.
    pub tick: u64,
    /// None on a tick with no pitched voice: a breath, an "s" or a silence.
    pub heard: Option<MatchHeard>,
    pub sent: MatchSent,
}

/// One panel's knobs in the patch.
#[derive(Debug, Clone, Copy)]
pub struct PanelSet {
    pub reso: [f64; 3],
    pub cutoff: f64,
    /// CH VOLUME, dB; None when the channel is off or its volume shut.
    pub volume_db: Option<f64>,
    /// The key the cutoff is heard on, and whether one is held.
    pub key: u8,
    pub held: bool,
}

impl MatchSent {
    pub fn of(panels: &[PanelSet; 3]) -> Self {
        let up = |p: &&PanelSet| p.volume_db.is_some();
        let powers = panels.each_ref().map(|p| {
            p.volume_db.map_or([0.0; ENVELOPE_POINTS], |db| {
                let cutoff = moved_to(FITTED_KEY, p.cutoff, p.key);
                panel_power(&[p.reso[0], p.reso[1], p.reso[2], db, cutoff])
            })
        });
        Self {
            bands: panels.iter().any(|p| up(&p)).then(|| bands(&together(&powers))),
            resonators: panels.map(|p| p.reso.map(|r| r as f32)),
            sounds: panels.iter().filter(up).any(|p| p.held),
        }
    }
}

/// How far down a full push moves the whole spectrum, octaves: 9 semitones, a throat 1.7 times as
/// long. On the model it moves the answers to nine singers' vowels 8.1 dB on average and leaves a
/// singer's five 0.95 as far from each other as they were, 0.89 to 1.05 (2026-12-31). Five made-up
/// vowels move 5.6 dB and stay 0.93 as far.
/// Two other targets were tried and dropped, with the vowel table before. With the spectrum's
/// levels drawn away from the voice's average the vowels came nearer each other, since no setting
/// reaches such a spectrum; with the first two formants moved apart the answers moved about 2 dB.
const DEEPER_OCT: f64 = 0.75;
/// The share of that at the lowest point, 200 Hz, and how far over it the whole shift holds, octaves.
/// A closed vowel's first formant, 270 Hz, then stays on the axis: shifted whole, "ee" lost it and
/// came out brighter.
const DEEPER_LOW: (f64, f64) = (0.3, 0.9);
/// The share of a push over which the pushed answer fades in from the plain one: it brings a push let
/// go back to the plain answer.
///
/// It mixes settings and not sounds, so it needs the two searches near one place. A push that begins on
/// a held vowel starts there (`Deeper::answer`): held at 0.05 it moves the answer to a real vowel 0.23 dB
/// on average and 0.64 at most, for 0.92 and 6.50 when it started from the table. Two things stay
/// (2026-12-31, on the model, 45 vowels):
///
/// - On the way down the pushed search may stand elsewhere than the plain one. After a full push, one of
///   0.004 is 0.96 dB from the plain answer on the worst vowel and over 0.2 on four.
/// - Past the fade the pushed search can itself cross to other settings in one tick, with no solved vowel
///   taking over. The worst is male2's "i", whose sound otherwise stands still on most ticks. On a push
///   rising by 0.005 a tick it moves 2.66 dB in one tick, at 0.53; the largest move on the average vowel
///   is 0.45. The start on the plain search's place does not mend this. What it does to the worst rise
///   depends on the speed: 2.65 dB from the table and 2.69 from the plain search's place at 0.002 a tick,
///   1.93 and 2.66 at 0.005, 2.88 and 2.66 at 0.01, 5.09 and 2.12 at 0.02, 7.27 and 2.41 at 0.05. The
///   average is lower with it at every one of these. Falling by 0.005 a tick, 0.44 and 1.70.
const FADE_PUSH: f64 = 0.15;

/// Match pushed: a second search, toward the voice's spectrum moved down (`push`, the module). The
/// plain search goes on beside it and is what the push comes back to.
#[derive(Debug, Clone, Default)]
pub(crate) struct Deeper {
    search: VoiceMatch,
    /// The last envelope heard, dB: a push that moves in a breath moves that one.
    last: Option<Envelope>,
}

impl Deeper {
    /// One tick, with the envelope heard on it if any.
    pub fn hear(&mut self, voice: Option<&Envelope>) {
        if let Some(voice) = voice.filter(|v| v.iter().all(|x| x.is_finite())) {
            self.last = Some(*voice);
        }
    }

    /// The last envelope heard, moved down for a push of `push`. Over the voice's highest point its
    /// level there holds.
    fn target(&self, push: f64) -> Option<Envelope> {
        let last = self.last.as_ref()?;
        let step = (ENVELOPE_HZ.1 / ENVELOPE_HZ.0).log2() / (ENVELOPE_POINTS - 1) as f64;
        Some(std::array::from_fn(|i| {
            let (least, whole_at) = DEEPER_LOW;
            let share = (least + (1.0 - least) * i as f64 * step / whole_at).min(1.0);
            let x = (i as f64 + push * share * DEEPER_OCT / step).min((ENVELOPE_POINTS - 1) as f64);
            let j = (x as usize).min(ENVELOPE_POINTS - 2);
            last[j] + (last[j + 1] - last[j]) * (x - j as f64) as f32
        }))
    }

    /// The settings for a push of `push`, over 0, where `plain` is the search without it; None until
    /// that has found some. A push that begins searches on from the plain search's place, so the two
    /// stand at one setting and not at two of much the same sound, which the fade would mix.
    pub fn answer(&mut self, push: f64, plain: &VoiceMatch) -> Option<Matched> {
        let (at, plain) = (plain.at?, *plain.found()?);
        let Some(target) = self.target(push) else { return Some(plain) };
        if self.search.at.is_none() {
            self.search = VoiceMatch { at: Some(at), damping: FIRST_DAMPING, ..VoiceMatch::default() };
        }
        self.search.follow(&target);
        let Some(deeper) = self.search.found() else { return Some(plain) };
        let share = (push / FADE_PUSH).min(1.0);
        let mix = |a: f64, b: f64| a + (b - a) * share;
        Some(Matched {
            reso: std::array::from_fn(|p| std::array::from_fn(|k| mix(plain.reso[p][k], deeper.reso[p][k]))),
            cutoff: std::array::from_fn(|p| mix(plain.cutoff[p], deeper.cutoff[p])),
            under_db: std::array::from_fn(|p| mix(plain.under_db[p], deeper.under_db[p])),
            error_db: deeper.error_db,
        })
    }

    /// The push is over: the next one searches from where the plain search then stands.
    pub fn end(&mut self) {
        self.search = VoiceMatch::default();
    }
}

/// The search, kept from tick to tick.
#[derive(Debug, Clone, Default)]
pub struct VoiceMatch {
    at: Option<[f64; KNOBS]>,
    damping: f64,
    found: Option<Matched>,
    /// The voice's shape on this tick and the answer's.
    heard: Option<([f64; ENVELOPE_POINTS], [f64; ENVELOPE_POINTS])>,
}

impl VoiceMatch {
    /// The settings found last. They stand through a breath or a consonant, which has no envelope.
    pub fn found(&self) -> Option<&Matched> {
        self.found.as_ref()
    }

    /// The voice this tick heard and the answer to it; none when it heard none.
    pub fn heard(&self) -> Option<MatchHeard> {
        let ((voice, answer), found) = self.heard.as_ref().zip(self.found)?;
        Some(MatchHeard { voice: bands(voice), answer: bands(answer), error_db: found.error_db as f32 })
    }

    /// One tick with no voice: the settings stand.
    pub fn rest(&mut self) {
        self.heard = None;
    }

    /// One tick toward `voice`.
    pub fn follow(&mut self, voice: &Envelope) {
        self.follow_from(voice, vowels());
    }

    /// `follow` with the solved vowels given: `solve` makes the table with this search and scores
    /// other tables with it.
    fn follow_from(&mut self, voice: &Envelope, solved: &[Vowel]) {
        self.rest();
        if voice.iter().any(|v| !v.is_finite()) {
            return;
        }
        let voice = shape(voice.map(f64::from));
        let error = |u: &[f64; KNOBS]| rms(&together(&panels(u)), &voice);
        let Some(near) = solved.iter().min_by(|a, b| rms(&a.1, &voice).total_cmp(&rms(&b.1, &voice))) else { return };
        let mut u = match self.at {
            Some(u) if error(&u) <= rms(&near.1, &voice) + JUMP_DB => u,
            _ => {
                self.damping = FIRST_DAMPING;
                near.0
            }
        };
        let from = u;
        let scale = (ENVELOPE_POINTS as f64).sqrt();
        let cost = |sound: &[f64; ENVELOPE_POINTS], u: &[f64; KNOBS]| {
            rms(sound, &voice).powi(2) + u.iter().zip(&from).map(|(a, b)| (HOLD * (a - b)).powi(2)).sum::<f64>()
        };
        let mut parts = panels(&u);
        let mut sound = together(&parts);
        let mut now = cost(&sound, &u);
        for _ in 0..STEPS {
            const H: f64 = 1e-3;
            // Moving one knob changes one panel, so only that one is worked out again.
            let slopes: [[f64; ENVELOPE_POINTS]; KNOBS] = std::array::from_fn(|k| {
                let (mut moved, mut with) = (u, parts);
                moved[k] += H;
                with[k / PER_PANEL] = panel_power(&panel_knobs(&moved, k / PER_PANEL));
                let s = together(&with);
                std::array::from_fn(|i| (s[i] - sound[i]) / H / scale)
            });
            let mut a = [[0.0; KNOBS]; KNOBS];
            let mut b = [0.0; KNOBS];
            for i in 0..KNOBS {
                for j in 0..KNOBS {
                    a[i][j] = slopes[i].iter().zip(&slopes[j]).map(|(x, y)| x * y).sum();
                }
                a[i][i] += HOLD * HOLD + self.damping + 1e-5;
                b[i] = -slopes[i].iter().zip(sound.iter().zip(&voice)).map(|(g, (s, v))| g * (s - v) / scale).sum::<f64>()
                    - HOLD * HOLD * (u[i] - from[i]);
            }
            let Some(step) = solve(a, b) else { break };
            let next: [f64; KNOBS] = std::array::from_fn(|i| (u[i] + step[i].clamp(-1.5, 1.5)).clamp(-MOST, MOST));
            let next_parts = panels(&next);
            let next_sound = together(&next_parts);
            let c = cost(&next_sound, &next);
            if c < now {
                (u, parts, sound, now) = (next, next_parts, next_sound, c);
                self.damping = (self.damping / 4.0).max(1e-4);
            } else {
                self.damping = (self.damping * 6.0).min(10.0);
            }
        }
        self.at = Some(u);
        let k: [[f64; PER_PANEL]; 3] = std::array::from_fn(|p| panel_knobs(&u, p));
        let loudest = k.iter().map(|p| p[3]).fold(f64::MIN, f64::max);
        self.found = Some(Matched {
            reso: k.map(|p| [p[0], p[1], p[2]]),
            cutoff: k.map(|p| p[4]),
            under_db: k.map(|p| p[3] - loudest),
            error_db: rms(&sound, &voice),
        });
        self.heard = Some((voice, sound));
    }
}

pub mod reference;
pub mod solve;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curves::volume_under;

    /// A spectral envelope with peaks at `formants`, the second 6 dB and the third 12 dB under the
    /// first, over a floor 30 dB down.
    fn vowel(formants: [f64; 3]) -> Envelope {
        std::array::from_fn(|i| {
            let hz = envelope_hz()[i];
            let power: f64 = formants
                .iter()
                .zip([1.0, 0.25, 0.063])
                .map(|(&f, gain)| {
                    let x = hz / f;
                    gain * (x * 0.2).powi(2) / ((1.0 - x * x).powi(2) + (x * 0.2).powi(2))
                })
                .sum();
            (10.0 * (power + 0.001).log10()) as f32
        })
    }

    /// Two sounds the synth can make, at settings that are not in the vowel table, are each found
    /// within 2 dB by the fifth tick, the second inside 50 ms of the voice changing to it. Seen
    /// failing with no search (`STEPS` 0: 2.8 dB) and with no jump to a solved vowel (8.0 dB).
    #[test]
    fn a_sound_is_found_and_the_next_one_followed() {
        let mut m = VoiceMatch::default();
        let made = |knobs: [[f64; PER_PANEL]; 3]| -> Envelope { together(&knobs.map(|k| panel_power(&k))).map(|v| v as f32) };
        let dark = made([[0.35, 0.45, 0.55, 0.0, 0.5], [0.4, 0.5, 0.6, -6.0, 0.45], [0.3, 0.6, 0.7, -12.0, 0.6]]);
        let bright = made([[0.28, 0.66, 0.74, -3.0, 0.9], [0.3, 0.7, 0.8, 0.0, 0.95], [0.25, 0.62, 0.85, -9.0, 0.85]]);
        for v in [dark, bright] {
            let voice = shape(v.map(f64::from));
            let before = m.found().map_or(f64::MAX, |f| {
                let knobs: [[f64; PER_PANEL]; 3] = std::array::from_fn(|p| {
                    let r = f.reso[p];
                    [r[0], r[1], r[2], f.under_db[p], f.cutoff[p]]
                });
                rms(&together(&knobs.map(|k| panel_power(&k))), &voice)
            });
            (0..5).for_each(|_| m.follow(&v));
            let error = m.found().unwrap().error_db;
            assert!(error < 2.0 && before > 5.0, "{error:.2} dB off after five ticks, {before:.2} before them");
        }
    }

    /// The bands hold 12, 8 and 8 points. Panels set to an answer, on whatever key each plays, give the
    /// answer's bands. One that is shut counts for nothing, and with all three shut there are no
    /// bands, while the resonators stay where they are set.
    #[test]
    fn panels_set_to_the_answer_give_its_bands() {
        let step = |from, to| std::array::from_fn(|i| if (from..to).contains(&i) { 1.0 } else { 0.0 });
        assert_eq!(bands(&step(0, 12)), [1.0, 0.0, 0.0]);
        assert_eq!(bands(&step(12, 20)), [0.0, 1.0, 0.0]);
        assert_eq!(bands(&step(20, 28)), [0.0, 0.0, 1.0]);
        let mut m = VoiceMatch::default();
        assert_eq!(m.heard(), None);
        (0..10).for_each(|_| m.follow(&vowel([730.0, 1090.0, 2440.0])));
        let (found, heard) = (*m.found().unwrap(), m.heard().unwrap());
        assert_eq!(heard.error_db, found.error_db as f32);
        let keys = [36, FITTED_KEY, 60];
        let mut panels: [PanelSet; 3] = std::array::from_fn(|p| PanelSet {
            reso: found.reso[p],
            cutoff: found.cutoff_on(p, keys[p]),
            volume_db: Some(found.under_db[p] - 6.0),
            key: keys[p],
            held: p == 1,
        });
        let sent = MatchSent::of(&panels);
        let got = sent.bands.unwrap();
        assert!(got.iter().zip(heard.answer).all(|(a, b)| (a - b).abs() < 0.5), "{got:?} for {:?}", heard.answer);
        assert!(sent.sounds);
        panels[1].volume_db = None;
        assert!(!MatchSent::of(&panels).sounds, "the panel with the note is shut");
        assert_ne!(MatchSent::of(&panels).bands, sent.bands);
        panels.iter_mut().for_each(|p| p.volume_db = None);
        assert_eq!(MatchSent::of(&panels), MatchSent { bands: None, resonators: sent.resonators, sounds: false });
        m.rest();
        assert_eq!((m.heard(), m.found().is_some()), (None, true), "a breath is no voice, and the settings stand");
    }

    /// The model's sound for an answer.
    fn sound(m: &Matched) -> [f64; ENVELOPE_POINTS] {
        together(&std::array::from_fn(|p| panel_power(&[m.reso[p][0], m.reso[p][1], m.reso[p][2], m.under_db[p], m.cutoff[p]])))
    }

    /// The model's sound for Match's answer to each of `vowels`, held 60 ticks one after another:
    /// plain, and on a push of `push`.
    fn answers(vowels: &[Envelope; 5], push: f64) -> [[[f64; ENVELOPE_POINTS]; 2]; 5] {
        let (mut plain, mut deeper) = (VoiceMatch::default(), Deeper::default());
        vowels.map(|v| {
            let mut last = None;
            for _ in 0..60 {
                plain.follow(&v);
                deeper.hear(Some(&v));
                let found = *plain.found().unwrap();
                last = Some([found, deeper.answer(push, &plain).unwrap()]);
            }
            last.unwrap().map(|m| sound(&m))
        })
    }

    fn mean(v: impl IntoIterator<Item = f64>) -> f64 {
        let v: Vec<f64> = v.into_iter().collect();
        v.iter().sum::<f64>() / v.len() as f64
    }

    const NAMES: [&str; 5] = ["a", "e", "i", "o", "u"];

    /// The five vowels, in `NAMES`' order, of each of nine singers the vowel table was not made from.
    ///
    /// They are made from VocalSet (CC BY 4.0), the singers female2, 4, 6 and 8 and male2, 4, 6, 8 and
    /// 10 by its own ids. Each envelope is the mean in dB over the singer's held notes on that vowel, 37
    /// to 153 of them, as Match's own reader gives them; `tests/vowel_table.rs` in ps3300-mcp makes the
    /// file again from the recordings.
    fn held_out() -> Vec<(String, [Envelope; 5])> {
        #[derive(serde::Deserialize)]
        struct Vowel {
            db: Envelope,
        }
        #[derive(serde::Deserialize)]
        struct HeldOut {
            singers: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vowel>>,
        }
        let held_out: HeldOut = serde_json::from_str(include_str!("voice_match/held_out_vowels.json")).unwrap();
        assert_eq!(held_out.singers.len(), 9);
        held_out.singers.into_iter().map(|(singer, vowels)| (singer, NAMES.map(|v| vowels[v].db))).collect()
    }

    /// `read` on each of the 45 held-out vowels, once the plain search has stood 60 ticks on it. That
    /// search goes on through a singer's five, as it does in playing.
    fn after_plain(read: impl Fn(&Envelope, &mut VoiceMatch) -> f64) -> Vec<(f64, String)> {
        let mut all = Vec::new();
        for (singer, vowels) in held_out() {
            let mut plain = VoiceMatch::default();
            for (v, name) in vowels.iter().zip(NAMES) {
                (0..60).for_each(|_| plain.follow(v));
                all.push((read(v, &mut plain.clone()), format!("{singer} {name}")));
            }
        }
        all
    }

    /// The furthest the pushed answer to `v` stands from the plain one over 60 ticks of a push of `push`, dB.
    fn most_moved(v: &Envelope, plain: &mut VoiceMatch, deeper: &mut Deeper, push: f64) -> f64 {
        let ticks = (0..60).map(|_| {
            plain.follow(v);
            deeper.hear(Some(v));
            rms(&sound(plain.found().unwrap()), &sound(&deeper.answer(push, plain).unwrap()))
        });
        ticks.fold(0.0, f64::max)
    }

    /// A push moves the synth's answers to five made-up vowels, in the model's own dB: 3.28 at a half and
    /// 5.63 at a full push. Seen failing with `DEEPER_OCT` at 0 (0.91 at both).
    #[test]
    fn a_push_moves_the_answers() {
        let vowels = [[730.0, 1090.0, 2440.0], [270.0, 2290.0, 3010.0], [300.0, 870.0, 2240.0], [530.0, 1840.0, 2480.0], [570.0, 840.0, 2410.0]].map(vowel);
        let moved = |push: f64| mean(answers(&vowels, push).map(|[plain, pushed]| rms(&plain, &pushed)));
        let (half, full) = (moved(0.5), moved(1.0));
        assert!(half > 3.0 && full > 4.3, "the answers moved {half:.2} dB at a half and {full:.2} at a full push");
    }

    /// On a full push a singer's five vowels stay nearly as far from each other, so a word stays a word:
    /// the nine singers keep at least 0.93 of the mean distance on average, and none under 0.85.
    ///
    /// Measured, 0.954 on average, from 0.890 (male10) to 1.053 (female2). Real voices do not all keep
    /// 0.95: six of the nine keep less. Some of that is lost before any search, since the spectra moved
    /// down keep 0.940 to 0.994 themselves, 0.970 on average. With the vowel table before, 0.891 on
    /// average and 0.814 at the least (2026-12-31).
    ///
    /// Seen failing with that table, and with every pushed spectrum drawn 30% toward one line, which
    /// stands at 0 dB at 200 Hz and falls 5 dB an octave (0.780 and 0.605).
    #[test]
    fn a_push_keeps_real_vowels_apart() {
        let kept: Vec<(f64, String)> = held_out()
            .into_iter()
            .map(|(singer, vowels)| {
                let a = answers(&vowels, 1.0);
                let apart = |k: usize| mean((0..5).flat_map(|i| (0..i).map(move |j| (i, j))).map(|(i, j)| rms(&a[i][k], &a[j][k])));
                (apart(1) / apart(0), singer)
            })
            .collect();
        let all = mean(kept.iter().map(|k| k.0));
        let least = kept.iter().map(|k| k.0).fold(f64::MAX, f64::min);
        assert!(all >= 0.93 && least >= 0.85, "the singers keep {all:.3} of their vowels' distance on average, the least {least:.3}: {kept:.3?}");
    }

    /// On a full push the middle of weight of every held-out vowel goes down by more than a point of the
    /// envelope. The least is 1.04, female8's "o"; with the vowel table before it was 0.74, male10's "u",
    /// the only one under a point (2026-12-31).
    ///
    /// Seen failing with that table, and with `DEEPER_OCT` at 0 (0.00 points on nearly every vowel).
    #[test]
    fn a_push_brings_every_real_vowel_down() {
        // Points from the bottom of the axis, each by its power.
        let middle = |s: &[f64; ENVELOPE_POINTS]| {
            let power = s.map(|db| 10f64.powf(db / 10.0));
            power.iter().enumerate().map(|(i, p)| i as f64 * p).sum::<f64>() / power.iter().sum::<f64>()
        };
        let down: Vec<(f64, String)> = held_out()
            .into_iter()
            .flat_map(|(singer, vowels)| {
                let falls = answers(&vowels, 1.0).map(|[plain, pushed]| middle(&plain) - middle(&pushed));
                falls.into_iter().zip(NAMES).map(move |(fall, name)| (fall, format!("{singer} {name}")))
            })
            .collect();
        let short: Vec<_> = down.iter().filter(|d| d.0 <= 1.0).collect();
        assert!(down.len() == 45 && short.is_empty(), "{} of {} vowels go down by a point or less: {short:.2?}", short.len(), down.len());
    }

    /// A push of 0.004 begun on a held vowel, the first push or one after a full push that ended, moves
    /// no answer by 0.2 dB: the most is 0.02 either way. With the vowel table before it was 0.004 on the
    /// first push and 0.13 on one after another (2026-12-31).
    ///
    /// Seen failing with the pushed search starting from the table and not from the plain search's place
    /// (4 of 45 vowels over, male8's "u" by 0.96 dB), and with `Deeper::end` leaving the search where it
    /// was. Not asked of the made-up vowels: where the vowel changes under a push that is held, the two
    /// searches can part again, and a push of 0.004 held over those five moves them 0.27 dB on average.
    #[test]
    fn a_hair_of_a_push_begun_on_a_vowel_is_the_plain_answer() {
        for ended in [false, true] {
            let moved = after_plain(|v, plain| {
                let mut deeper = Deeper::default();
                if ended {
                    most_moved(v, plain, &mut deeper, 1.0);
                    deeper.end();
                }
                most_moved(v, plain, &mut deeper, 0.004)
            });
            let over: Vec<_> = moved.iter().filter(|m| m.0 >= 0.2).collect();
            assert!(
                moved.len() == 45 && over.is_empty(),
                "a hair of a push (one before it: {ended}) moves {} of {} answers by 0.2 dB or more: {over:.2?}",
                over.len(),
                moved.len()
            );
        }
    }

    /// A full push let go to 0.004 gives the plain answer but for a small move: `FADE_PUSH`'s work, since
    /// the pushed search does not always find the plain one's place again. The bound is on the average over
    /// the 45 vowels, the measured 0.103 dB times 1.25.
    ///
    /// A limit of the way down, which no bound here covers: male8's "u" stands 0.96 dB from the plain
    /// answer, and three more vowels stand over 0.2 (`FADE_PUSH`).
    ///
    /// Seen failing with no fade, the pushed answer always whole (1.18 dB on average, female4's "e" the
    /// worst at 3.95), and with the vowel table before (0.21; 2026-12-31).
    #[test]
    fn a_push_let_go_to_a_hair_is_the_plain_answer_again() {
        let moved = after_plain(|v, plain| {
            let mut deeper = Deeper::default();
            most_moved(v, plain, &mut deeper, 1.0);
            most_moved(v, plain, &mut deeper, 0.004)
        });
        let all = mean(moved.iter().map(|m| m.0));
        let worst = moved.iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        assert!(moved.len() == 45 && all < 0.13, "let go to a hair, the answers stand {all:.2} dB from the plain ones on average, the worst {worst:.2?}");
    }

    /// A push that rises from 0 by 0.02 a tick, on a held vowel, moves no answer by 1.2 dB in one tick
    /// while it is inside the fade: the start on the plain search's place, with the push moving. The most
    /// is 0.990, male2's "i", and the bound is that times 1.25. With the vowel table before, 1.15.
    ///
    /// It covers nothing past the fade: what happens there is in `FADE_PUSH`'s doc (male2's "i" moves
    /// 2.12 dB in one tick at this speed). The fade holds seven such ticks, and the test asks for all
    /// seven: with `FADE_PUSH` at 0.01 it would ask nothing and pass, and it fails there.
    ///
    /// Seen failing with the pushed search starting from the table: 5 of 45 vowels over, male8's "u" by
    /// 5.09 dB (2026-12-31).
    #[test]
    fn a_push_rising_inside_the_fade_does_not_jump() {
        let pushes: Vec<f64> = (1..).map(|k| 0.02 * f64::from(k)).take_while(|&push| push <= FADE_PUSH).collect();
        assert_eq!(pushes.len(), 7, "the bound was measured over seven ticks inside the fade: measure it again");
        let moved = after_plain(|v, plain| {
            let mut deeper = Deeper::default();
            deeper.hear(Some(v));
            let (mut was, mut most) = (sound(plain.found().unwrap()), 0.0f64);
            for &push in &pushes {
                plain.follow(v);
                let now = sound(&deeper.answer(push, plain).unwrap());
                most = most.max(rms(&was, &now));
                was = now;
            }
            most
        });
        let over: Vec<_> = moved.iter().filter(|m| m.0 >= 1.2).collect();
        assert!(
            moved.len() == 45 && over.is_empty(),
            "a push rising inside the fade moves {} of {} answers by 1.2 dB or more in one tick: {over:.2?}",
            over.len(),
            moved.len()
        );
    }

    /// A voice gliding between "ah" and "ee" and back every 600 ms, with half a dB of noise on every
    /// point, moves a resonator 0.44 CCs a tick on average. Seen failing with `HOLD` at 0 (0.71).
    #[test]
    fn a_gliding_voice_moves_the_knobs_no_more_than_it_must() {
        let mut m = VoiceMatch::default();
        let (mut seed, mut t) = (1u32, 0.0f64);
        let mut tick = |m: &mut VoiceMatch| {
            t += 0.01;
            let way = 0.5 - 0.5 * (t / 0.6 * std::f64::consts::TAU).cos();
            let glide = |a: f64, b: f64| a * (b / a).powf(way);
            let wavering = vowel([glide(730.0, 270.0), glide(1090.0, 2290.0), glide(2440.0, 3010.0)]).map(|p| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                p + ((seed >> 8) as f32 / (1 << 24) as f32 - 0.5)
            });
            m.follow(&wavering);
            m.found().unwrap().reso
        };
        let mut was = [[0.0; 3]; 3];
        (0..100).for_each(|_| was = tick(&mut m));
        let mut moved = 0.0;
        for _ in 0..200 {
            let now = tick(&mut m);
            moved += was.iter().flatten().zip(now.iter().flatten()).map(|(a, b)| (a - b).abs() * 127.0).sum::<f64>() / 9.0;
            was = now;
        }
        let a_tick = moved / 200.0;
        assert!(a_tick < 0.55,"a resonator moves {a_tick:.2} CCs a tick");
    }

    /// The vowel table parses whole, every row inside the knobs' ranges.
    #[test]
    fn every_solved_vowel_reads() {
        assert_eq!(vowels().len(), 96);
        assert!(vowels().iter().all(|(u, s)| u.iter().chain(s).all(|v| v.is_finite())));
    }

    /// 16.2 dB under CC 100 is CC 40, as measured; nothing under the loudest changes it, and a
    /// shut panel stays shut.
    #[test]
    fn the_volume_law_reads_back() {
        let cc = |v: f64| (v * 127.0).round() as i32;
        assert_eq!(cc(volume_under(100.0 / 127.0, -16.2)), 40);
        assert_eq!(cc(volume_under(64.0 / 127.0, 0.0)), 64);
        assert_eq!(cc(volume_under(64.0 / 127.0, -8.4)), 44);
        assert_eq!(volume_under(0.0, 0.0), 0.0);
    }

    /// `volume_under` gives, bit for bit, what it gave while the law stood in this file: the hash
    /// and the five knobs were read off that code before the move. Every CC against 0 to -70 dB in
    /// half dB steps.
    #[test]
    fn the_volume_law_gives_what_it_gave_in_this_file() {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for cc in 0..=127u32 {
            for half in 0..=140u32 {
                let knob = volume_under(f64::from(cc) / 127.0, -f64::from(half) / 2.0);
                for byte in knob.to_bits().to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
                }
            }
        }
        let read = [(127.0, 0.0), (127.0, -6.0), (100.0, -20.0), (80.0, -3.3), (12.0, -10.0)].map(|(cc, db)| volume_under(cc / 127.0, db));
        assert_eq!(read, [1.0, 0.4876057159521726, 0.2736220472440945, 0.5039370078740157, 0.04896206156048676]);
        assert_eq!(hash, 2073670822927640511);
    }

    /// The cutoff found on C3 is turned down on a higher key, whose filter opens with it.
    #[test]
    fn the_cutoff_follows_the_key() {
        let m = Matched { reso: [[0.5; 3]; 3], cutoff: [0.5; 3], under_db: [0.0; 3], error_db: 0.0 };
        assert_eq!(m.cutoff_on(0, 48), 0.5);
        assert!(m.cutoff_on(0, 72) < 0.45, "{}", m.cutoff_on(0, 72));
    }
}
