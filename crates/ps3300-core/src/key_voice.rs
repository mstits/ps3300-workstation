//! The key voice: what a key says to a Stage mode while nobody sings into it.
//!
//! A policy's rules read a voice: its level, its formants, its bands, its pitch. With a key down
//! and no voice over the gate the runner reads this instead, so every rule goes on as it does under
//! a voice, and no rule is written twice. `KeySinger` turns the keys held into one mouth: each press
//! opens it from a closed vowel to an open one, a hold moves it slowly between open vowels, and the
//! last key let go closes it. `Said` is what that mouth sounds like on one tick, in the units the
//! mic is read in. `policy::Runner` says when the keys lead and when a voice does.
//!
//! One mouth serves every key held. Its note is the key pressed last, so a legato line climbs or
//! falls as it is played; keys that go down within `CHORD_S` of each other are one press, whose note
//! is its lowest key, the chord's bass, and stays so until the press's last key is up: fingers never
//! lift together. When the newest press is let go with an older one still down for `CHORD_S` more, the
//! note goes back to it and no new syllable starts.
//!
//! What a press depends on: which press of the run it is (its vowels, drawn from a seed), how fast
//! presses follow each other and how far it leaps (its level, and how quickly it opens). The synth's
//! keyboard sends velocity 64 whatever the touch (`policy::KEYBOARD_VELOCITY`), so how hard a key is
//! struck cannot be read.
//!
//! A phrase ends when: the last key is let go (a mouth still opening opens first, then it closes over
//! `CLOSE_S`), the run stops, or `policy::Runner::replace` swaps in a policy with no key voice. A
//! voice that takes over does not end it: the mouth goes on unheard, so it is where it should be when
//! the voice leaves.

use std::collections::VecDeque;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::motion::noise;
use crate::policy::{
    CHARACTER_LEAP, CHARACTER_RATE_HZ, CONSONANT_OWN_DB, KEY_RATE_WINDOW_S, LEAK_HEARD_S, LEAK_OVER_DB, LEAK_TAIL_MS, PolicyInputs, SILENT_DBFS, TALKBOX_LEVEL_OWN_DB,
    TICK_HZ, VOICE_FADE_S, VOICE_NOTE_GAP_S, VOICE_PHRASE_S, VoiceNow,
};
use crate::strike::{SLOPPY_LATE_MS, SLOPPY_LENGTH_OCTAVES, SLOPPY_SIZE, Sloppy};
use crate::voice_match::{Envelope, envelope_hz};

/// Keys that perform a voice's part while nobody sings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyVoice {
    /// How far over the singer's own loud level the keys speak at their loudest, -24 to 24 dB.
    /// Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_db: Option<f32>,
    /// The share of presses that begin with an "s" or "sh", 0 to 1. Default 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consonants: Option<f32>,
}

/// The range of `KeyVoice::level_db`, dB.
pub const KEY_LEVEL_DB: (f32, f32) = (-24.0, 24.0);

impl KeyVoice {
    /// What is wrong with it.
    pub(crate) fn check(&self) -> Result<(), String> {
        let level = self.level_db.unwrap_or(0.0);
        if !(KEY_LEVEL_DB.0..=KEY_LEVEL_DB.1).contains(&level) {
            return Err(format!("key_voice.level_db {level} is outside {} to {}", KEY_LEVEL_DB.0, KEY_LEVEL_DB.1));
        }
        let share = self.consonants.unwrap_or(0.0);
        if !(0.0..=1.0).contains(&share) {
            return Err(format!("key_voice.consonants {share} is outside 0 to 1"));
        }
        Ok(())
    }
}

/// The vowels, F1 to F3 in Hz: Peterson and Barney's means for 33 men (1952), whose first two
/// formants `run_tick::VOWELS_HZ` holds under the same names. OO and EE are the closed ones, tongue
/// back and front; the rest are open.
const OO: [f64; 3] = [300.0, 870.0, 2240.0];
const EE: [f64; 3] = [270.0, 2290.0, 3010.0];
/// AW, AH, UH, AE, EH.
const OPEN: [[f64; 3]; 5] =
    [[570.0, 840.0, 2410.0], [730.0, 1090.0, 2440.0], [640.0, 1190.0, 2390.0], [660.0, 1720.0, 2410.0], [530.0, 1840.0, 2480.0]];

/// How far apart two vowels in a row stand at least, octaves over the first two formants together,
/// so the change is heard: AH to UH is 0.23 and AE to EH 0.33. A design choice: it
/// leaves three or four of the five to pick from.
const VOWELS_APART: f64 = 0.5;

/// How long the mouth takes to open, s. In 23 takes of a voice the level rose from 20 dB under a
/// stretch's peak to 3 dB under it in 60 to 160 ms, the middle half of 694 stretches, 90 at the
/// median (2026-12-23). `CLOSED_DB` is where that rise starts, against the singer's loud level.
pub const OPEN_S: f64 = 0.09;
pub const CLOSED_DB: f64 = -20.0;
/// How long it takes to close when the last key is let go, s: in the same stretches the level fell
/// from 3 to 15 dB under the peak in 120 ms at the quick quarter, 180 at the median. The quick one,
/// so the sound ends with the key.
pub const CLOSE_S: f64 = 0.12;
/// The level it closes to, dB: under the foot of every level map the Stage modes read.
pub const SHUT_DB: f64 = -40.0;
/// How long it closes for between two presses with no gap, s. A design choice.
pub const DIP_S: f64 = 0.04;
/// The most of the time between two presses that the closing and the opening take, so a note let go
/// half way to the next has opened: at 12 presses a second 8 and 21 ms of the 42. From
/// `QUICK_HZ[0]` presses a second to `QUICK_HZ[1]` the mouth also starts nearer its open level, up
/// to `QUICK_OPEN` of the way there, since a rise through a volume map takes a tick or two more.
/// Design choices.
const DIP_SHARE: f64 = 0.1;
const OPEN_SHARE: f64 = 0.25;
const QUICK_HZ: [f64; 2] = [4.0, 8.0];
const QUICK_OPEN: f64 = 0.6;
/// How loud a held key speaks, dB against the singer's loud level, and the loudest playing. In 19
/// takes of a voice the levels under a note had their mean 7.4 dB under the loud level at the
/// median (2026-12-23).
pub const HELD_DB: f64 = -7.0;
pub const LOUD_DB: f64 = -1.0;
/// How long a hold stays on one vowel and how long it takes to reach the next, s. Design choices.
pub const STAY_S: f64 = 0.8;
pub const GLIDE_S: f64 = 0.7;
/// Keys that go down this close together are one press, s. A design choice.
pub const CHORD_S: f64 = 0.05;
/// How long an "s" lasts, s, and its consonant level against the singer's loud level, dB. In the
/// takes above 596 unvoiced stretches lasted 60 ms at the median and 110 at the upper quarter. The
/// level is a design choice inside the map that opens RIGHT (`policy::CONSONANT_OWN_DB`).
pub const S_S: f64 = 0.06;
pub const S_DB: f64 = -26.0;
/// A press begins with an "s" only after a note at least this long, s: the "s" comes out of the
/// note's own time, and a short note would be all "s" and no tone. The first press of a run has no
/// note before it and never has one. Time for the "s", an opening and as much again: a design choice.
pub const S_AFTER_S: f64 = 0.2;
/// The centre of the hiss, Hz, from an "sh" to an "s": the ends of `policy::HISS_CENTROID_HZ`.
const S_HZ: [f64; 2] = [3500.0, 6500.0];
/// Keeps the presses' random path apart from the strikes' and the knobs'.
const PATH: u64 = 0x6b_65_79;

/// How the mouth stands: the three formants, octaves over 1 Hz, and the level, dB against the
/// singer's loud level.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mouth {
    formants: [f64; 3],
    db: f64,
}

impl Mouth {
    fn at(vowel: [f64; 3], db: f64) -> Self {
        Self { formants: vowel.map(f64::log2), db }
    }

    /// `share` of the way from here to `to`.
    fn toward(self, to: Self, share: f64) -> Self {
        let mix = |a: f64, b: f64| a + (b - a) * share;
        Self { formants: std::array::from_fn(|k| mix(self.formants[k], to.formants[k])), db: mix(self.db, to.db) }
    }
}

/// What the mouth is doing.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Stage {
    #[default]
    Silent,
    /// Closing between two presses.
    Dip,
    /// The "s" some presses begin with.
    Hiss,
    Open,
    /// Standing on an open vowel, then gliding to another.
    Stay,
    Glide,
    Shut,
}

/// One press's own numbers, drawn when it lands.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Press {
    /// When its syllable starts: the press, and the sloppy lateness.
    starts: f64,
    /// How long the mouth closes first when it is open, s; under a tick, not at all.
    dip_s: f64,
    from: Mouth,
    to: Mouth,
    open_s: f64,
    hiss_hz: Option<f64>,
}

/// What the key voice sounds like on one tick, in the mic's units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Said {
    /// The note it speaks on; none while the mouth closes after the last key.
    pub key: Option<u8>,
    /// A press started its syllable on this tick.
    pub struck: bool,
    /// Its level, dB against the singer's loud level.
    pub own_db: f64,
    /// F1 to F3, Hz.
    pub formants: [f64; 3],
    /// While it hisses: the consonant level, dB against the loud level, and the hiss's centre, Hz.
    pub hiss: Option<(f64, f64)>,
}

/// The keys as one mouth, followed tick by tick on the ticks' own times.
#[derive(Debug, Clone, Default)]
pub(crate) struct KeySinger {
    /// The keys down, each with the press it went down in.
    down: Vec<(u8, u64)>,
    /// The note of each press with a key down, and of the one the mouth is on.
    roots: Vec<(u64, u8)>,
    /// The press the mouth's note is of.
    on: u64,
    /// Since when that press has had no key down while an older one has, s.
    left_at: Option<f64>,
    presses: u64,
    pressed_at: Option<f64>,
    /// When the last key went up with none left down, s.
    up_at: Option<f64>,
    /// When each press of the last `KEY_RATE_WINDOW_S` landed, s.
    lately: VecDeque<f64>,
    /// The note of the press before, for the leap.
    before: Option<u8>,
    note: Option<u8>,
    vowel: usize,
    stage: Stage,
    /// The leg the mouth is on: from, to, since when and for how long.
    leg: Option<(Mouth, Mouth, f64, f64)>,
    next: Option<Press>,
    current: Option<Press>,
}

impl KeySinger {
    /// How hard the playing asks for: 0 for a held key up to 1, by the presses a second over
    /// `CHARACTER_RATE_HZ` and what the last leap adds, as a character's energy is.
    fn energy(&self, leap: f64) -> f64 {
        let [slow, fast] = CHARACTER_RATE_HZ;
        let rate = self.lately.len() as f64 / KEY_RATE_WINDOW_S;
        (((rate - slow) / (fast - slow)).clamp(0.0, 1.0) + CHARACTER_LEAP * (leap / 12.0).min(1.0)).min(1.0)
    }

    /// An open vowel at least `VOWELS_APART` from the last, for draw `u` between -1 and 1.
    fn another(&mut self, u: f64) -> [f64; 3] {
        let from = OPEN[self.vowel];
        let apart = |to: [f64; 3]| (to[0] / from[0]).log2().hypot((to[1] / from[1]).log2());
        let far: Vec<usize> = (0..OPEN.len()).filter(|&k| apart(OPEN[k]) >= VOWELS_APART).collect();
        self.vowel = far[(((u + 1.0) / 2.0 * far.len() as f64) as usize).min(far.len() - 1)];
        OPEN[self.vowel]
    }

    /// Take the keys held at `now_s` and say what they sound like; none while they are silent.
    pub fn step(&mut self, now_s: f64, keys: &[u8], voice: &KeyVoice, sloppy: Option<Sloppy>) -> Option<Said> {
        const SLACK: f64 = 0.1 / TICK_HZ;
        let were_down = !self.down.is_empty();
        self.down.retain(|(k, _)| keys.contains(k));
        if were_down && self.down.is_empty() {
            self.up_at = Some(now_s);
        }
        let mut fresh: Vec<u8> = keys.iter().copied().filter(|k| !self.down.iter().any(|(d, _)| d == k)).collect();
        fresh.dedup();
        if let Some(lowest) = fresh.iter().copied().min() {
            let joins = self.pressed_at.is_some_and(|t| now_s - t < CHORD_S - SLACK) && !self.down.is_empty();
            if !joins {
                // How long since the press before, and how long its note lasted.
                let gap = self.pressed_at.map(|t| now_s - t);
                let lasted = self.pressed_at.map(|t| self.up_at.filter(|&up| up > t).unwrap_or(now_s) - t);
                self.presses += 1;
                self.pressed_at = Some(now_s);
                self.lately.push_back(now_s);
                self.trim_lately(now_s);
                self.next = Some(self.press(now_s, lowest, gap, lasted, voice, sloppy));
            }
            match self.roots.last_mut().filter(|r| r.0 == self.presses) {
                Some(root) => root.1 = root.1.min(lowest),
                None => self.roots.push((self.presses, lowest)),
            }
            self.down.extend(fresh.iter().map(|&k| (k, self.presses)));
        }
        self.trim_lately(now_s);
        let newest = self.down.iter().map(|d| d.1).max();
        // A press its key left before it started, late as Sloppy has it, still says its syllable.
        let struck = self.next.filter(|p| now_s >= p.starts - SLACK);
        if let Some(mut p) = struck {
            (self.next, self.on, self.left_at) = (None, self.presses, None);
            let now = self.mouth(now_s);
            // From silence the mouth is closed already; from a sound it closes first, or with no time
            // for that changes its vowel at once.
            let open = self.stage != Stage::Silent && now.db > p.from.db;
            if open && p.dip_s >= 1.0 / TICK_HZ - SLACK {
                self.go(Stage::Dip, now, p.from, now_s, p.dip_s);
            } else {
                if open {
                    p.from.db = now.db;
                }
                self.begin(p, now_s);
            }
            self.current = Some(p);
        } else if self.next.is_none() {
            // The keys of the press the note is of are up. An older press takes the note once it is
            // clear that its own keys stay.
            match newest.filter(|&n| n != self.on) {
                None => self.left_at = None,
                Some(n) => {
                    if now_s - *self.left_at.get_or_insert(now_s) >= CHORD_S - SLACK {
                        (self.on, self.left_at) = (n, None);
                    }
                }
            }
            if newest.is_none() && matches!(self.stage, Stage::Stay | Stage::Glide) {
                self.shut(now_s);
            }
        }
        let (down, on, next) = (&self.down, self.on, self.next.map(|_| self.presses));
        self.roots.retain(|r| r.0 == on || Some(r.0) == next || down.iter().any(|d| d.1 == r.0));
        self.note = self.roots.iter().find(|r| r.0 == on).map(|r| r.1).filter(|_| newest.is_some() || struck.is_some());
        // Whatever leg is over, the next one starts where it ended.
        while let Some((_, to, at, len)) = self.leg.filter(|l| now_s >= l.2 + l.3 - SLACK) {
            let then = at + len;
            match (self.stage, self.current) {
                (Stage::Dip, Some(p)) => self.begin(p, then),
                (Stage::Hiss, Some(p)) => self.go(Stage::Open, p.from, p.to, then, p.open_s),
                // Let go of while it opened.
                (Stage::Open, _) if newest.is_none() => self.shut(then),
                (Stage::Open | Stage::Glide, _) => self.go(Stage::Stay, to, to, then, STAY_S),
                (Stage::Stay, _) => {
                    let n = self.presses.wrapping_mul(0x1_0001) ^ then.to_bits();
                    let vowel = self.another(noise(PATH ^ seed(sloppy) << 8, n));
                    let next = Mouth::at(vowel, HELD_DB + (LOUD_DB - HELD_DB) * self.energy(0.0));
                    self.go(Stage::Glide, to, next, then, GLIDE_S);
                }
                _ => {
                    self.stage = Stage::Silent;
                    self.leg = None;
                }
            }
        }
        if self.stage == Stage::Silent {
            return None;
        }
        let mouth = self.mouth(now_s);
        let hiss = self.current.and_then(|p| p.hiss_hz).filter(|_| self.stage == Stage::Hiss);
        // The policy's level goes on last: a policy swapped in under a held key moves its maps on the
        // same tick, and the mouth's own legs know nothing of it.
        let level = f64::from(voice.level_db.unwrap_or(0.0));
        Some(Said {
            key: self.note,
            struck: struck.is_some(),
            own_db: mouth.db + level,
            formants: mouth.formants.map(f64::exp2),
            hiss: hiss.map(|hz| (S_DB + level, hz)),
        })
    }

    fn trim_lately(&mut self, now_s: f64) {
        while self.lately.front().is_some_and(|&t| now_s - t >= KEY_RATE_WINDOW_S - 0.1 / TICK_HZ) {
            self.lately.pop_front();
        }
    }

    /// Draw the press that landed at `now_s` on `note`, `gap` s after the one before, whose note
    /// `lasted` so many s; none for the first.
    fn press(&mut self, now_s: f64, note: u8, gap: Option<f64>, lasted: Option<f64>, voice: &KeyVoice, sloppy: Option<Sloppy>) -> Press {
        let path = PATH ^ seed(sloppy) << 8;
        let draw = |k: u64| noise(path, self.presses * 8 + k);
        let (front, pick, hiss_hz, hisses) = (draw(0) > 0.0, draw(1), draw(2), draw(3));
        let (late, stretch, reach) = (draw(4), draw(5), draw(6));
        let a = sloppy.and_then(Sloppy::amount).unwrap_or(0.0);
        let leap = self.before.replace(note).map_or(0.0, |b| (f64::from(note) - f64::from(b)).abs());
        let energy = self.energy(leap);
        let mut closed = Mouth::at(if front { EE } else { OO }, CLOSED_DB);
        // A loose press opens a little further or less far, and never past the singer's loudest.
        let reach = 1.0 + a * SLOPPY_SIZE * reach;
        let mut to = closed.toward(Mouth::at(self.another(pick), HELD_DB + (LOUD_DB - HELD_DB) * energy), reach);
        to.db = to.db.min(0.0);
        let gap = gap.unwrap_or(f64::INFINITY);
        let quick = ((1.0 / gap - QUICK_HZ[0]) / (QUICK_HZ[1] - QUICK_HZ[0])).clamp(0.0, 1.0);
        closed.db += quick * QUICK_OPEN * (to.db - closed.db);
        let hisses = (hisses + 1.0) / 2.0 < f64::from(voice.consonants.unwrap_or(0.0)) && lasted.is_some_and(|s| s >= S_AFTER_S - 0.1 / TICK_HZ);
        Press {
            // No later than an opening takes, or a loose press in fast playing has no time to sound.
            starts: now_s + (a * SLOPPY_LATE_MS / 1000.0 * (late + 1.0) / 2.0).min(OPEN_SHARE * gap),
            dip_s: DIP_S.min(DIP_SHARE * gap),
            from: closed,
            to,
            open_s: OPEN_S.min(OPEN_SHARE * gap) * (a * SLOPPY_LENGTH_OCTAVES * stretch).exp2(),
            hiss_hz: hisses.then_some(S_HZ[0] + (S_HZ[1] - S_HZ[0]) * (hiss_hz + 1.0) / 2.0),
        }
    }

    /// The mouth closes from `at`, the last key let go.
    fn shut(&mut self, at: f64) {
        let now = self.mouth(at);
        self.go(Stage::Shut, now, Mouth { db: SHUT_DB, ..self.current.map_or(now, |p| p.from) }, at, CLOSE_S);
    }

    /// The syllable of `p` starts at `at`: with its "s" when it has one.
    fn begin(&mut self, p: Press, at: f64) {
        match p.hiss_hz {
            Some(_) => {
                let quiet = Mouth { db: SHUT_DB.min(p.from.db), ..p.from };
                self.go(Stage::Hiss, quiet, quiet, at, S_S);
            }
            None => self.go(Stage::Open, p.from, p.to, at, p.open_s),
        }
    }

    fn go(&mut self, stage: Stage, from: Mouth, to: Mouth, at: f64, len: f64) {
        (self.stage, self.leg) = (stage, Some((from, to, at, len)));
    }

    /// Where the mouth stands at `now_s`: eased at both ends of its leg, but for an opening, which
    /// starts at its fastest so a short note is heard.
    fn mouth(&self, now_s: f64) -> Mouth {
        let Some((from, to, at, len)) = self.leg else { return Mouth::at(OO, SHUT_DB) };
        let p = ((now_s - at) / len.max(1e-6)).clamp(0.0, 1.0);
        from.toward(to, if self.stage == Stage::Open { p * (2.0 - p) } else { p * p * (3.0 - 2.0 * p) })
    }
}

/// The run's random path: Sloppy's seed, whether or not it is on.
fn seed(sloppy: Option<Sloppy>) -> u64 {
    u64::from(sloppy.map_or(0, |s| s.seed))
}

/// How the spoken bands are read: this many points, evenly spaced in octaves between these, Hz.
const POINTS: usize = 60;
const SPAN_HZ: (f64, f64) = (100.0, 10_000.0);

impl Said {
    /// The mouth's spectrum at `hz`, power: a glottal source with the lips' rise on it, falling 6 dB
    /// an octave over 150 Hz, through five resonances in series. The first three are the vowel's,
    /// 80, 100 and 170 Hz wide; the last two stand at 3300 and 3750 Hz, 250 and 200 wide, Klatt's
    /// (1980) for a man. In 29 recordings of a voice the two bands Voice mode reads stood 3.0 dB rms from
    /// this on the seven vowels, 6.4 at worst (2026-12-23).
    fn power(&self, hz: f64) -> f64 {
        let [f1, f2, f3] = self.formants;
        let source = 1.0 / (1.0 + (hz / 150.0).powi(2));
        [(f1, 80.0), (f2, 100.0), (f3, 170.0), (3300.0, 250.0), (3750.0, 200.0)].into_iter().fold(source, |p, (at, wide)| {
            let x = hz / at;
            p / ((1.0 - x * x).powi(2) + (wide * hz / at / at).powi(2))
        })
    }

    /// The level in the band `lo` to `hi` Hz, dB against the singer's loud level.
    pub fn band_db(&self, lo: f64, hi: f64) -> f64 {
        let step = (SPAN_HZ.1 / SPAN_HZ.0).powf(1.0 / (POINTS - 1) as f64);
        let (mut band, mut all) = (0.0, 0.0);
        for i in 0..POINTS {
            let hz = SPAN_HZ.0 * step.powi(i as i32);
            // Each point stands for a stretch of the spectrum as wide as itself.
            let power = self.power(hz) * hz;
            all += power;
            if (lo..hi).contains(&hz) {
                band += power;
            }
        }
        self.own_db + 10.0 * (band / all).max(1e-9).log10()
    }

    /// The spectral envelope Match follows, dB.
    pub fn envelope(&self) -> Envelope {
        envelope_hz().map(|hz| (10.0 * self.power(hz).log10()) as f32)
    }
}

/// How many presses back the synth's own level in the mic is judged from.
const LEAK_PRESSES: usize = 8;
/// How near a sounding note, semitones in its own octave, a pitch in the mic may be the synth's.
const LEAK_NEAR_ST: f64 = 0.6;
/// Once a voice leads it may fall this far under the level that let it in, dB, on a note that sounds.
/// Less than `LEAK_OVER_DB`, so that it stays over the synth's own level: a synth taken for a voice
/// for a moment would otherwise keep the lead for as long as its key was held.
const LEAK_HYSTERESIS_DB: f64 = 3.0;
/// For this long after a press, s, any pitch in the mic may be the synth's: a chord as it starts, its
/// notes still coming up to pitch, was read as a note it does not have for up to 0.15 s (a chord of
/// saws rendered into the mic's reader, 2026-12-23).
const LEAK_SETTLE_S: f64 = 0.2;
/// How long a voice must have been heard on pitches the synth was not sounding, s, before the run
/// takes the loud level it hears for a singer's. A design choice.
const LEAK_SUNG_S: f64 = 0.5;

/// A voice takes the lead from the keys once it stands this far over the foot of the policy's level
/// map, dB, where the volumes have opened to a sixth, and keeps it while it is over the foot: one
/// too faint to be heard must not silence a held key. Design choices.
const LEAD_OVER_FOOT_DB: f64 = 4.0;
/// And once it has done so on this many ticks in a row, 40 ms: over 25 recorded takes a shorter wait
/// handed the lead over to sounds that opened no volume. A design choice.
const LEAD_TICKS: u32 = 4;
/// A voice heard for less than this, s, is waited for `VOICE_NOTE_GAP_S` and not `VOICE_PHRASE_S`:
/// a cough or a knock is no phrase. A design choice.
const LEAD_SPOKE_S: f64 = 0.2;

/// Who speaks to the rules, the keys or the mic. Kept across update_policy as long as the policy
/// has a key voice.
///
/// A voice leads as soon as `VoiceNow` counts one that opens the policy's volumes
/// (`LEAD_OVER_FOOT_DB`), and goes on for `VOICE_PHRASE_S` past its last such reading, or
/// `VOICE_NOTE_GAP_S` when a key was pressed since or it was no more than a sound
/// (`LEAD_SPOKE_S`). Otherwise the keys lead while they speak. The synth in the mic
/// (`PolicyInputs::synth_in_mic`) must not take the lead from the keys that made it: a pitch that
/// sounds, or did in the last `LEAK_TAIL_MS`, counts as a voice only when it is louder than the synth
/// was after the last few presses, and noise with no pitch does not count at all.
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyLead {
    singer: KeySinger,
    voice: VoiceNow,
    /// The ticks in a row on which a voice opens the volumes, when one last did, and for how long it
    /// has, s.
    open_ticks: u32,
    heard_at: Option<f64>,
    spoke: f64,
    leads: bool,
    share: f64,
    stepped_at: Option<f64>,
    /// The loudest the mic read just after each of the last `LEAK_PRESSES` presses, dB over what the
    /// synth's volumes made: which, dB.
    leaks: VecDeque<(u64, f64)>,
    /// What the synth's volumes made in the last `LEAK_TAIL_MS`, as (time, dB).
    made: VecDeque<(f64, f64)>,
    /// The pitches the synth has sounded, MIDI, and when each last did, s.
    sounded: Vec<(f64, f64)>,
    /// How long a voice was heard on pitches the synth was not sounding, s.
    sung_apart: f64,
    /// What the mic heard at the last tick was the synth, with no voice leading.
    only_synth: bool,
}

/// What `KeyLead::step` is told of the run beside the mic.
pub(crate) struct Around<'a> {
    /// The pitches the synth sounds now, MIDI, and what the volumes of the panels they are on make
    /// together, dB (`Runner::pitches`).
    pub pitches: &'a [f64],
    pub made_db: f64,
    /// The singer's loud level, dBFS, and whether it was learned from a singer.
    pub loud: f64,
    pub known: bool,
    /// What the level maps read the mic against, dBFS (`PolicyInputs::voice_own_dbfs`).
    pub against: Option<f64>,
}

/// One tick on which the keys speak.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Lead {
    pub said: Said,
    /// How much of what the rules read is the keys', 0 to 1; the rest is the mic's.
    pub share: f64,
    /// The keys lead: the sung notes and the pitch are theirs.
    pub leads: bool,
}

impl KeyLead {
    /// Presses so far, keys pressed together counted once.
    pub fn presses(&self) -> u64 {
        self.singer.presses
    }

    /// Whether the keys led at the last tick.
    pub fn leads(&self) -> bool {
        self.leads
    }

    /// Whether the last tick took what the mic heard for the synth's own sound.
    pub fn hears_only_the_synth(&self) -> bool {
        self.only_synth
    }

    /// The key they speak on.
    pub fn note(&self) -> Option<u8> {
        self.singer.note
    }

    /// Whether the synth sounded `pitch`, in any octave, in the last `LEAK_TAIL_MS`.
    fn is_synths(&self, pitch: f64) -> bool {
        self.sounded.iter().any(|&(p, _)| ((pitch - p) - 12.0 * ((pitch - p) / 12.0).round()).abs() < LEAK_NEAR_ST)
    }

    /// One tick: `mic` as it was read, and what stands `around` it. None while the rules read the
    /// mic alone.
    pub fn step(&mut self, now_s: f64, mic: &PolicyInputs, voice: &KeyVoice, sloppy: Option<Sloppy>, around: &Around) -> Option<Lead> {
        const SLACK: f64 = 0.1 / TICK_HZ;
        let said = self.singer.step(now_s, &mic.keys, voice, sloppy);
        self.sounded.retain(|s| now_s - s.1 < LEAK_TAIL_MS as f64 / 1000.0 - SLACK);
        for &p in around.pitches {
            match self.sounded.iter_mut().find(|s| (s.0 - p).abs() < 0.05) {
                Some(s) => s.1 = now_s,
                None => self.sounded.push((p, now_s)),
            }
        }
        self.made.retain(|m| now_s - m.0 < LEAK_TAIL_MS as f64 / 1000.0 - SLACK);
        self.made.push_back((now_s, around.made_db));
        let voice_leads = !self.leads && self.heard_at.is_some_and(|t| now_s - t < VOICE_PHRASE_S - SLACK);
        // The level opens the tone panels, and a consonant's own level RIGHT's hiss.
        let over = f64::from(voice.level_db.unwrap_or(0.0)) + if voice_leads { 0.0 } else { LEAD_OVER_FOOT_DB };
        let clears = |db: Option<f32>, foot: f32| db.zip(around.against).is_some_and(|(db, a)| f64::from(db) - a >= f64::from(foot) + over);
        let hisses = mic.unvoiced.is_some_and(|u| u > 0.0) && clears(mic.consonant_dbfs, CONSONANT_OWN_DB[0]);
        let opens = hisses || clears(mic.level_dbfs, TALKBOX_LEVEL_OWN_DB[0]);
        let counts = if mic.synth_in_mic {
            let (pitch, level) = (mic.pitch_midi.map(f64::from), mic.level_dbfs.map_or(f64::MIN, f64::from));
            let own = pitch.filter(|&p| self.is_synths(p));
            // The most the synth's volumes made in the time the room may still hold it: one vowel is
            // 10 dB louder than the next, so a level heard means little without what made it.
            let made = self.made.iter().map(|m| m.1).fold(f64::NEG_INFINITY, f64::max);
            if own.is_some() && self.leads && self.singer.pressed_at.is_some_and(|t| now_s - t < LEAK_HEARD_S) {
                let (press, through) = (self.singer.presses, level - made);
                match self.leaks.back_mut().filter(|l| l.0 == press) {
                    Some(l) => l.1 = l.1.max(through),
                    None => self.leaks.push_back((press, through)),
                }
                if self.leaks.len() > LEAK_PRESSES {
                    self.leaks.pop_front();
                }
            }
            // The quietest of them, since a voice may have sung with some. A reading at the singer's
            // loud level is the singer, once that level is a singer's: until then it is a guess, and
            // a synth through loud speakers reaches it.
            let quietest = self.leaks.iter().map(|l| l.1).fold(f64::INFINITY, f64::min);
            let most = if around.known || self.sung_apart >= LEAK_SUNG_S { around.loud } else { f64::INFINITY };
            let over = (made + quietest + LEAK_OVER_DB).min(most) - if voice_leads { LEAK_HYSTERESIS_DB } else { 0.0 };
            // A voice that comes in with a press waits this out too: counting it meanwhile let a synth
            // at the singer's level lead 29% of a line in Sing.
            let settles = !voice_leads && self.singer.pressed_at.is_some_and(|t| now_s - t < LEAK_SETTLE_S);
            let theirs = (own.is_none() && !settles) || level >= over;
            self.voice.read(now_s, mic.pitch_midi.filter(|_| theirs), None)
        } else {
            self.voice.hear(now_s, mic)
        };
        self.only_synth = mic.synth_in_mic && !counts && !voice_leads;
        let dt = self.stepped_at.replace(now_s).map_or(0.0, |t| (now_s - t).max(0.0));
        if self.heard_at.is_some_and(|t| now_s - t >= VOICE_PHRASE_S - SLACK) {
            self.spoke = 0.0;
        }
        self.open_ticks = if counts && opens { self.open_ticks + 1 } else { 0 };
        if self.open_ticks >= if voice_leads { 1 } else { LEAD_TICKS } {
            self.heard_at = Some(now_s);
            self.spoke += dt;
            if mic.pitch_midi.is_some_and(|p| !self.is_synths(f64::from(p))) {
                self.sung_apart += dt;
            }
        }
        let Some(said) = said else {
            (self.leads, self.share) = (false, 0.0);
            return None;
        };
        let fresh = said.struck && self.share == 0.0 && !self.leads;
        let gone = self.heard_at.is_none_or(|t| {
            let pressed_since = self.singer.pressed_at.is_some_and(|p| p > t);
            now_s - t >= if pressed_since || self.spoke < LEAD_SPOKE_S { VOICE_NOTE_GAP_S } else { VOICE_PHRASE_S } - SLACK
        });
        // A voice that begins with the key is let through while it is still being counted; one counted
        // and too faint to open anything is not.
        self.leads = gone && (self.leads || !self.voice.begins() || (counts && !opens));
        self.share = match self.leads {
            // From silence the mouth itself starts closed.
            true if fresh => 1.0,
            true => (self.share + dt / VOICE_FADE_S).min(1.0),
            false => (self.share - dt / VOICE_FADE_S).max(0.0),
        };
        (self.leads || self.share > 0.0).then_some(Lead { said, share: self.share, leads: self.leads })
    }
}

impl Lead {
    /// `mic` with the keys' voice in the place of the singer's, by `share`: levels in dB, pitches
    /// and formants in octaves. `loud` is the singer's loud level, dBFS, `bands` the policy's voice
    /// bands and `transpose` how far over the sung note the policy plays.
    pub fn inputs(&self, mic: &PolicyInputs, loud: f64, bands: &[[f32; 2]], transpose: i32) -> PolicyInputs {
        let (said, w) = (&self.said, self.share);
        let mix = |a: Option<f64>, b: f64| a.filter(|a| a.is_finite()).map_or(b, |a| a + (b - a) * w);
        let db = |a: Option<f32>, b: f64| Some(mix(a.map(f64::from), b) as f32);
        let hz = |a: Option<f32>, b: f64| Some(mix(a.filter(|a| *a > 0.0).map(|a| f64::from(a).log2()), b.log2()).exp2() as f32);
        // Against what the mic is read against, which stands far over the loud level in a quiet room;
        // and a silent mic counts from where the mouth is shut, so the fade is heard all through.
        let theirs = mic.voice_own_dbfs.unwrap_or(loud);
        let against = mix(Some(theirs.min(loud)), loud);
        let level = |a: Option<f32>, own_db: f64| (against + mix(a.map(|a| (f64::from(a) - theirs).max(SHUT_DB)), own_db)) as f32;
        let consonant = said.hiss.map_or(SILENT_DBFS, |h| loud + h.0);
        let spoken = said.envelope();
        let envelope = mic.envelope_db.filter(|e| e.iter().all(|v| v.is_finite())).map_or(spoken, |e| {
            // Each about its own middle, as the match reads them.
            let middle = |e: &Envelope| e.iter().sum::<f32>() / e.len() as f32;
            let (a, b) = (middle(&e), middle(&spoken));
            std::array::from_fn(|k| (e[k] - a) + ((spoken[k] - b) - (e[k] - a)) * w as f32)
        });
        let [f1, f2, f3] = said.formants;
        let own = |theirs: Option<f32>, keys: Option<f32>| if self.leads { keys } else { theirs };
        PolicyInputs {
            f1_hz: hz(mic.f1_hz, f1),
            f2_hz: hz(mic.f2_hz, f2),
            f3_hz: hz(mic.f3_hz, f3),
            upper_peak_hz: own(mic.upper_peak_hz, None),
            vowel_balance_db: own(mic.vowel_balance_db, None),
            vowel_position: if self.leads { None } else { mic.vowel_position },
            level_dbfs: Some(level(mic.level_dbfs, said.own_db)),
            pitch_midi: own(mic.pitch_midi, said.key.map(|k| (i32::from(k) - transpose) as f32)),
            band_dbfs: bands.iter().enumerate().map(|(k, b)| level(mic.band_dbfs.get(k).copied(), said.band_db(f64::from(b[0]), f64::from(b[1])))).collect(),
            unvoiced: own(mic.unvoiced, Some(if said.hiss.is_some() { 1.0 } else { 0.0 })),
            hf_centroid_hz: own(mic.hf_centroid_hz, said.hiss.map(|h| h.1 as f32)),
            hf_balance_db: own(mic.hf_balance_db, None),
            consonant_dbfs: db(mic.consonant_dbfs, consonant),
            burst_dbfs: own(mic.burst_dbfs, None),
            hf_share: own(mic.hf_share, None),
            air_db: own(mic.air_db, None),
            cpp_db: own(mic.cpp_db, None),
            tilt_db: own(mic.tilt_db, None),
            h1_a1_db: own(mic.h1_a1_db, None),
            pulse_ms: own(mic.pulse_ms, None),
            envelope_db: Some(envelope),
            under_gate_midi: own(mic.under_gate_midi, None),
            voice_head: Some(mix(mic.voice_head, 0.0)),
            voice_fry: Some(mix(mic.voice_fry, 0.0)),
            voice_own_dbfs: Some(against),
            ..mic.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upper_peak_only_follows_the_mic_while_the_mic_leads() {
        let mic = PolicyInputs { upper_peak_hz: Some(1700.), vowel_balance_db: Some(-1.), vowel_position: Some(1), hf_balance_db: Some(3.), ..Default::default() };
        let said = Said { key: Some(60), struck: false, own_db: 0., formants: [600., 1400., 2500.], hiss: None };
        for leads in [true, false] {
            let input = Lead { said, share: 0.5, leads }.inputs(&mic, -20., &[], 0);
            assert_eq!(input.upper_peak_hz, if leads { None } else { mic.upper_peak_hz });
            assert_eq!(input.vowel_balance_db, if leads { None } else { mic.vowel_balance_db });
            assert_eq!(input.vowel_position, if leads { None } else { mic.vowel_position });
            assert_eq!(input.hf_balance_db, if leads { None } else { mic.hf_balance_db });
        }
    }
    use crate::cc::{mixer, panel};
    use crate::hardware::{CcTarget, HardwarePatch};
    use crate::policy::{Policy, PolicySpec, Runner, STAGE_SENSITIVITY_DB, factory_at};
    use crate::settings::SingChords;

    /// One tick as the synth holds it: the patch, the run's notes and the seconds.
    struct Tick {
        t: f64,
        live: HardwarePatch,
        notes: Vec<(u8, u8)>,
    }

    impl Tick {
        fn volume(&self, p: usize) -> u8 {
            self.live.get(CcTarget::Mixer, mixer::CH_VOLUME[p])
        }

        fn knob(&self, p: u8, cc: u8) -> u8 {
            self.live.get(CcTarget::Panel(p), cc)
        }
    }

    fn mode(name: &str) -> PolicySpec {
        factory_at(name, STAGE_SENSITIVITY_DB, SingChords::Steady).unwrap()
    }

    fn play(spec: PolicySpec, ticks: u32, at: impl Fn(f64) -> PolicyInputs) -> Vec<Tick> {
        let mut live = HardwarePatch::default();
        if let Some(setup) = &spec.setup {
            live = crate::semantic::SemanticPatch::from_hardware(&live).applied(setup).to_hardware(Default::default());
        }
        let mut r = Runner::new(Policy::new(spec).unwrap());
        (1..=ticks)
            .map(|k| {
                let t = f64::from(k) / TICK_HZ;
                for w in r.tick(t, &PolicyInputs { time_s: t, ..at(t) }, &live) {
                    live.set(w.target, w.cc, w.value);
                }
                Tick { t, live: live.clone(), notes: r.sounding().to_vec() }
            })
            .collect()
    }

    /// Keys as (key, from, to), s, under a mic that is not there.
    fn keys(line: &'static [(u8, f64, f64)]) -> impl Fn(f64) -> PolicyInputs {
        move |t| PolicyInputs { keys: line.iter().filter(|(_, a, b)| (*a..*b).contains(&(t + 1e-9))).map(|k| k.0).collect(), ..Default::default() }
    }

    fn silence() -> PolicyInputs {
        PolicyInputs { level_dbfs: Some(-90.0), unvoiced: Some(0.0), consonant_dbfs: Some(-100.0), band_dbfs: vec![-90.0; 2], envelope_db: Some([-90.0; 28]), ..Default::default() }
    }

    /// A voice on "ah" at `level` dBFS, singing `pitch`.
    fn ah(level: f32, pitch: f32) -> PolicyInputs {
        PolicyInputs {
            f1_hz: Some(730.0),
            f2_hz: Some(1090.0),
            f3_hz: Some(2440.0),
            level_dbfs: Some(level),
            pitch_midi: Some(pitch),
            band_dbfs: vec![level - 2.0, level - 10.0],
            unvoiced: Some(0.0),
            consonant_dbfs: Some(-100.0),
            hf_share: Some(0.05),
            envelope_db: Some(std::array::from_fn(|i| level - 0.4 * i as f32)),
            ..Default::default()
        }
    }

    fn at(ticks: &[Tick], t: f64) -> &Tick {
        ticks.iter().find(|x| (x.t - t).abs() < 1e-6).unwrap()
    }

    /// Where the mouth stands on LEFT and CENTER: Voice puts the jaw on one and the tongue on the
    /// other, the rest both on each.
    fn vowel(t: &Tick) -> [u8; 4] {
        [t.knob(0, panel::RESO_1), t.knob(0, panel::RESO_2), t.knob(1, panel::RESO_1), t.knob(1, panel::RESO_2)]
    }

    fn apart(a: [u8; 4], b: [u8; 4]) -> u8 {
        a.iter().zip(b).map(|(a, b)| a.abs_diff(b)).max().unwrap()
    }

    const LINE: &[(u8, f64, f64)] = &[(60, 0.2, 0.6), (62, 0.8, 1.2), (64, 1.4, 1.8), (65, 2.0, 2.4), (67, 2.6, 3.0), (69, 3.2, 3.6)];

    /// A line of notes talks in Talkbox and Voice with no microphone at all: LEFT is shut before the
    /// first key and between them, opens within 30 ms of each, starts each from a closed vowel and
    /// stands on another open one than the press before. Seen failing with the runner reading the
    /// mic alone (LEFT never opened), with `another` always on one vowel, and with a missing mic not
    /// read as silence (LEFT at 100 before the first key).
    #[test]
    fn a_line_of_keys_talks_with_no_microphone() {
        for name in ["talkbox", "voice"] {
            let ticks = play(mode(name), 400, keys(LINE));
            let mut last = None;
            for &(key, down, up) in LINE {
                let shut = at(&ticks, down - 0.02).volume(0);
                assert_eq!(shut, 0, "{name} {key}: LEFT stands at {shut} before the key");
                // Where a press starts with an "s" the mouth opens after it.
                let opens = ticks.iter().find(|t| t.t >= down && t.volume(0) > 0).expect("the key opens LEFT");
                assert!(opens.t - down <= 0.03 + S_S, "{name} {key}: open {} s after the press", opens.t - down);
                let (open, first) = (at(&ticks, up - 0.02), vowel(opens));
                assert!(open.volume(0) > 40, "{name} {key}: open at {}", open.volume(0));
                assert!(apart(first, vowel(open)) >= 8, "{name} {key}: from {first:?} to {:?}", vowel(open));
                assert!(last.is_none_or(|l| apart(l, vowel(open)) >= 5), "{name} {key}: {last:?} then {:?}", vowel(open));
                last = Some(vowel(open));
            }
        }
    }

    /// A key held in Talkbox stays open and moves from vowel to vowel, no faster than its glide.
    /// Seen failing with the stay made endless: one vowel in 6 s.
    #[test]
    fn a_held_key_moves_slowly_from_vowel_to_vowel() {
        let ticks = play(mode("talkbox"), 620, keys(&[(60, 0.1, 9.0)]));
        let seen: Vec<[u8; 4]> = [0.9, 2.4, 3.9, 5.4].map(|t| vowel(at(&ticks, t))).to_vec();
        assert!(seen.windows(2).all(|w| apart(w[0], w[1]) >= 5), "{seen:?}");
        assert!(ticks[30..].iter().all(|t| t.volume(0) > 40), "it never shuts");
        let step = ticks[30..].windows(2).map(|w| apart(vowel(&w[0]), vowel(&w[1]))).max().unwrap();
        assert!(step <= 3, "{step} CC in one tick");
    }

    /// About one press in three begins with an "s" in Voice, on RIGHT alone and before the mouth
    /// opens; none does in Talkbox. Seen failing with `consonants` read as 0.
    #[test]
    fn some_presses_in_voice_begin_with_an_s_on_right() {
        let presses = |t: f64| PolicyInputs { keys: if t % 0.5 < 0.3 { vec![60] } else { vec![] }, ..Default::default() };
        for (name, from, to) in [("voice", 20, 50), ("talkbox", 0, 0)] {
            let ticks = play(mode(name), 6000, presses);
            let hisses: Vec<usize> = (1..ticks.len()).filter(|&k| ticks[k].volume(2) > 0 && ticks[k - 1].volume(2) == 0).collect();
            if name == "talkbox" {
                // RIGHT speaks the vowel there.
                assert!(ticks.iter().all(|t| t.knob(2, panel::SG_MOD_ON) < 64), "talkbox hissed");
                continue;
            }
            assert!((from..=to).contains(&hisses.len()), "{} of 120 presses", hisses.len());
            assert!(hisses.iter().all(|&k| ticks[k + 3].volume(0) == 0 && ticks[k + 3].volume(1) == 0), "LEFT and CENTER wait for the vowel");
        }
    }

    fn sing(set: impl Fn(&mut crate::policy::SungNotes)) -> PolicySpec {
        let mut spec = mode("sing");
        set(spec.sung_notes.as_mut().unwrap());
        spec
    }

    /// One key in Sing is a sung note: its fifth and tenth sound on CENTER and RIGHT within 20 ms, LEFT
    /// sounds the key itself and gets no note, and the chord ends after the key. In a key the chord
    /// is the scale's: E in C major is minor, and C sharp is C or D's, with LEFT bent a semitone onto
    /// it. Seen failing with the sung notes stepped on the mic (no note), with LEFT's note sent, and
    /// with `left_off` left out (LEFT's FINE at rest under C sharp).
    #[test]
    fn one_key_in_sing_plays_its_chord_in_the_key_set() {
        use crate::settings::{SingKey, SingScale, Tonic};
        let major = SingKey { tonic: Tonic::C, scale: SingScale::Major };
        let chord = |key: Option<SingKey>, held: &'static [(u8, f64, f64)]| {
            let ticks = play(sing(|n| n.key = key), 200, keys(held));
            assert!(at(&ticks, 1.9).notes.is_empty(), "the chord ends with the key");
            // The bend once the scoop is over.
            (at(&ticks, 0.22).notes.clone(), at(&ticks, 0.5).knob(0, panel::SG_FINE))
        };
        let (free, rest) = chord(None, &[(64, 0.2, 1.0)]);
        assert_eq!(free, [(1, 71), (2, 80)]);
        assert_eq!(chord(Some(major), &[(64, 0.2, 1.0)]), (vec![(1, 71), (2, 79)], rest), "E minor in C");
        let (notes, fine) = chord(Some(major), &[(61, 0.2, 1.0)]);
        let root = notes[0].1 - 7;
        assert!([60, 62].contains(&root), "{notes:?}");
        assert!(fine.abs_diff(rest) >= 60, "LEFT's FINE goes from {rest} to {fine}");
    }

    /// Of keys pressed together the lowest is the note sung; a key added later takes over, and gives
    /// back to the ones still held. Seen failing with the highest taken.
    #[test]
    fn a_chord_sings_its_lowest_key_and_a_later_key_takes_over() {
        let ticks = play(sing(|_| ()), 250, keys(&[(67, 0.2, 2.0), (60, 0.2, 2.0), (64, 0.23, 2.0), (72, 1.0, 1.5)]));
        let fifth = |t: f64| at(&ticks, t).notes.iter().find(|n| n.0 == 1).unwrap().1;
        assert_eq!([0.22, 0.6, 1.1, 1.7].map(fifth), [67, 67, 79, 67]);
    }

    /// Four keys a bar on the beat of TEMPO: CENTER blooms higher on the bar's first than on the
    /// next, the same key each time. Seen failing with no beat counted in `step_keys`.
    #[test]
    fn the_tempo_is_heard_from_the_keys() {
        use crate::settings::SingMeter;
        let beat = |t: f64| PolicyInputs { keys: if t % 0.5 < 0.4 { vec![60] } else { vec![] }, ..Default::default() };
        let spec = sing(|n| n.meter = Some(SingMeter { beats: 4, bpm: 120 }));
        let ticks = play(spec, 1000, beat);
        let loud = |n: f64| at(&ticks, n * 0.5 + 0.35).volume(1);
        for bar in [1.0, 2.0, 3.0] {
            let (first, second) = (loud(bar * 4.0), loud(bar * 4.0 + 1.0));
            assert!(first >= second + 3, "bar {bar}: {first} then {second}");
        }
    }

    /// Match and Robot, a key held, a voice for 1 s and then nobody: the panels sound on after it. Seen
    /// failing with the runner reading the mic alone (all three at 0).
    #[test]
    fn a_held_key_sounds_on_after_a_voice_has_left() {
        for name in ["match", "robot"] {
            let held = |t: f64| PolicyInputs { keys: vec![60], ..if (1.0..2.0).contains(&t) { ah(-30.0, 52.0) } else { silence() } };
            let ticks = play(mode(name), 600, held);
            for t in [0.8, 1.8, 3.5, 5.5] {
                let v = (0..3).map(|p| at(&ticks, t).volume(p)).max().unwrap();
                assert!(v > 40, "{name} at {t} s: {v}");
            }
        }
    }

    /// A voice that comes in over a held key leads after 100 ms, on its own vowel and pitch, and no
    /// volume jumps as it comes or as the keys take over again 0.6 s after it. Seen failing with
    /// VOICE_FADE_S at 0.001: LEFT fell 53 CC in one tick.
    #[test]
    fn a_voice_leads_and_neither_change_jumps() {
        // Quiet, so the change is a large one.
        const QUIET: f32 = -45.0;
        let held = |t: f64| PolicyInputs { keys: vec![60], ..if (2.0..4.0).contains(&t) { ah(QUIET, 52.0) } else { silence() } };
        let spec = PolicySpec { voice_gate_dbfs: Some(-70.0), ..mode("talkbox") };
        let ticks = play(spec.clone(), 700, held);
        let with_voice = at(&ticks, 3.0);
        let (own, alone) = (vowel(with_voice), play(PolicySpec { key_voice: None, ..spec }, 300, held));
        assert_eq!(own, vowel(at(&alone, 3.0)), "the voice's own vowel");
        assert!(with_voice.volume(0).abs_diff(at(&alone, 3.0).volume(0)) <= 2, "and its level, inside the hysteresis");
        for (from, what) in [(1.9, "the voice came"), (4.0, "it left")] {
            let (a, b) = (at(&ticks, from).volume(0), at(&ticks, from + 1.0).volume(0));
            let step = ticks.windows(2).filter(|w| w[0].t > from && w[1].t < from + 1.0).map(|w| w[0].volume(0).abs_diff(w[1].volume(0))).max().unwrap();
            assert!(a.abs_diff(b) > 30 && step <= 16, "{what}: from {a} to {b}, {step} CC in one tick");
        }
    }

    /// The keys teach the run nothing about the singer: a run whose keys spoke for 20 s keeps no
    /// level, no range and no voice. Seen failing with `step_keys` counting its level.
    #[test]
    fn the_keys_are_not_taken_for_the_singer() {
        for name in ["sing", "talkbox", "match"] {
            let mut r = Runner::new(Policy::new(mode(name)).unwrap());
            let live = HardwarePatch::default();
            for k in 1..2000 {
                let t = f64::from(k) / TICK_HZ;
                let keys = if t % 1.0 < 0.7 { vec![60 + (t as u8 % 5) * 2] } else { vec![] };
                r.tick(t, &PolicyInputs { keys, time_s: t, ..silence() }, &live);
            }
            assert!(r.keys_speak() || r.report()["key_voice"]["syllables"] == 20, "{name}: {}", r.report()["key_voice"]);
            let read = r.sung_readings(20.0);
            assert!(read.notes > 10 && read.loud_level_dbfs == f64::NEG_INFINITY, "{name}: {read:?}");
            assert_eq!(r.voice_profile(None), None, "{name}");
            assert!(!r.knows_the_voice());
        }
    }

    /// The synth in the mic at the note played does not take the lead from the keys, and a voice
    /// well over it, or on another note, does. Seen failing with the mic's pitch taken as it is
    /// (`KeyLead::step` never asking what sounds): the synth took the lead.
    #[test]
    fn the_synth_in_the_mic_is_not_a_voice() {
        let leads = |voice: Option<(f32, f32)>| {
            let mut r = Runner::new(Policy::new(mode("talkbox")).unwrap());
            let live = HardwarePatch::default();
            let mut led = Vec::new();
            for k in 1..300 {
                let t = f64::from(k) / TICK_HZ;
                let mic = match voice.filter(|_| t >= 1.0) {
                    Some((level, pitch)) => ah(level, pitch),
                    None if t >= 0.12 => ah(-50.0, 48.1),
                    None => silence(),
                };
                r.tick(t, &PolicyInputs { keys: if t >= 0.1 { vec![60] } else { vec![] }, synth_in_mic: true, time_s: t, ..mic }, &live);
                led.push((r.keys_speak(), r.hears_only_the_synth()));
            }
            led
        };
        assert!(leads(None)[15..].iter().all(|&l| l == (true, true)), "the synth took the lead, or was said to be a voice");
        for (level, pitch) in [(-38.0, 48.0), (-50.0, 52.0)] {
            assert!(leads(Some((level, pitch)))[110..].iter().all(|&l| l == (false, false)), "a voice at {level} dBFS on {pitch} did not");
        }
    }

    /// Whether the keys lead on each tick from the first key on, of `name` played from `live` with
    /// the synth in the mic.
    fn keys_lead(name: &str, live: &HardwarePatch, ticks: u32, at: impl Fn(f64) -> PolicyInputs) -> Vec<(f64, bool)> {
        let mut r = Runner::new(Policy::new(mode(name)).unwrap());
        let mut led = Vec::new();
        for k in 1..=ticks {
            let t = f64::from(k) / TICK_HZ;
            let inputs = PolicyInputs { synth_in_mic: true, time_s: t, ..at(t) };
            r.tick(t, &inputs, live);
            if !inputs.keys.is_empty() {
                led.push((t, r.keys_speak()));
            }
        }
        led
    }

    /// The synth in the mic is known by the pitch it sounds, not by the key's number: transposed by
    /// COARSE, FINE or a key's TEMPERAMENT pot it still does not take the lead. Seen failing with
    /// `Runner::pitches` giving the key numbers (COARSE and FINE), and with the pot left out of it.
    #[test]
    fn a_transposed_synth_in_the_mic_is_not_a_voice() {
        let near = |want: f32, span: f32| (0..128u8).min_by_key(|&v| ((crate::codec::cc_to_bipolar(v, span) - want).abs() * 1e4) as i64).unwrap();
        for (cc, value, up) in [(panel::SG_COARSE, near(5.0, 7.0), 5.0), (panel::SG_FINE, near(70.0, 100.0), 0.7), (panel::TEMPERAMENT[0], near(-90.0, 100.0), -0.9)] {
            let mut live = HardwarePatch::default();
            (0..3).for_each(|p| live.set(CcTarget::Panel(p), cc, value));
            let led = keys_lead("talkbox", &live, 300, |t| PolicyInputs { keys: if t >= 0.1 { vec![60] } else { vec![] }, ..if t >= 0.12 { ah(-45.0, 48.0 + up) } else { silence() } });
            assert!(led.iter().all(|l| l.1), "up {up}: {:?}", led.iter().find(|l| !l.1));
        }
    }

    /// The room holds a note after its key is up: 200 ms later the next key is not cut by it. Seen
    /// failing with only the notes sounding now asked about.
    #[test]
    fn the_tail_of_the_last_note_is_not_a_voice() {
        let led = keys_lead("talkbox", &HardwarePatch::default(), 300, |t| {
            let keys = match t {
                t if (0.1..0.9).contains(&t) => vec![60],
                t if t >= 1.1 => vec![67],
                _ => vec![],
            };
            PolicyInputs { keys, ..if t < 0.12 { silence() } else if t < 1.6 { ah(-45.0, 48.0) } else { ah(-45.0, 55.0) } }
        });
        assert!(led.iter().all(|l| l.1), "{:?}", led.iter().find(|l| !l.1));
    }

    /// Through loud speakers the synth stands in the mic over the loud level a run starts with,
    /// which is a guess; and a chord as it starts is misread as another note. Neither is a voice.
    /// Seen failing with the level capped at `loud` from the start, and with `LEAK_SETTLE_S` at 0.
    #[test]
    fn a_loud_synth_in_the_mic_is_not_a_voice() {
        for (level, name) in [(-25.0, "talkbox"), (-20.0, "sing")] {
            let led = keys_lead(name, &HardwarePatch::default(), 400, |t| {
                let keys = if t >= 0.1 { vec![60] } else { vec![] };
                PolicyInputs { keys, ..if t < 0.12 { silence() } else { ah(level, if t < 0.26 { 37.4 } else { 48.0 }) } }
            });
            assert!(led.iter().all(|l| l.1), "{name}: {:?}", led.iter().find(|l| !l.1));
        }
    }

    /// One vowel is louder than another, and the synth in the mic with it: a level is weighed against
    /// what the volumes made. Seen failing with `made` left out of `leaks`: the loud press led.
    #[test]
    fn a_louder_vowel_in_the_mic_is_not_a_voice() {
        let mut lead = KeyLead::default();
        let voice = KeyVoice::default();
        for k in 0..400 {
            let t = f64::from(k) / TICK_HZ;
            // A quiet press, then one 12 dB louder.
            let (key, made_db) = if t < 2.0 { (60, -20.0) } else { (62, -8.0) };
            let heard = (t % 2.0 >= 0.03).then_some(key as f32 - 12.0);
            let mic = PolicyInputs { keys: vec![key], synth_in_mic: true, pitch_midi: heard, ..ah(made_db as f32 - 30.0, 0.0) };
            let around = Around { pitches: &[f64::from(key)], made_db, loud: -30.0, known: false, against: Some(-30.0) };
            assert!(lead.step(t, &mic, &voice, None, &around).is_some_and(|l| l.leads), "at {t} s");
        }
    }

    /// A voice too faint to open the volumes does not silence a held key, and a knock in the mic
    /// gives it back 0.15 s after it, not 0.6. Seen failing with every reading of `VoiceNow` counted,
    /// and with the phrase waited for after any.
    #[test]
    fn a_sound_that_is_no_voice_does_not_cut_a_held_key() {
        let lowest = |mic: &'static dyn Fn(f64) -> Option<f32>| {
            let ticks = play(mode("talkbox"), 500, |t| PolicyInputs { keys: vec![60], ..mic(t).map_or(silence(), |l| ah(l, 52.0)) });
            (ticks.iter().filter(|t| t.t > 1.0).map(|t| t.volume(0)).min().unwrap(), at(&ticks, 2.45).volume(0))
        };
        let (faint, _) = lowest(&|t| (2.0..4.0).contains(&t).then_some(-58.0));
        assert!(faint > 60, "a faint voice brings LEFT to {faint}");
        let (_, after) = lowest(&|t| (2.0..2.1).contains(&t).then_some(-30.0));
        assert!(after > 60, "0.35 s after a knock LEFT is at {after}");
    }

    /// LEFT as the synth has it: the keyboard's own keys, and what the run plays there. A voice that
    /// sings across the note of a key held in Sing never stops that key or strikes it again, whatever
    /// note it is on, and nothing is left sounding after both. Seen failing with the run playing the
    /// voice's note on that key: struck again at 3.05 s; and with the run then letting go of it too:
    /// LEFT silent under the held key from 3.15 s.
    #[test]
    fn a_voice_across_a_held_key_does_not_stop_it() {
        for line in [[57.0, 55.0, 62.0], [55.0, 43.0, 55.0], [43.0, 45.0, 43.0]] {
            let mut r = Runner::new(Policy::new(mode("sing")).unwrap());
            let (mut live, mut sounds) = (HardwarePatch::default(), std::collections::BTreeSet::new());
            for k in 1..900 {
                let t = f64::from(k) / TICK_HZ;
                let keys = if (0.5..7.0).contains(&t) { vec![55] } else { vec![] };
                match k {
                    50 => drop(sounds.insert(55)),
                    700 => drop(sounds.remove(&55)),
                    _ => (),
                }
                let voice = (3.0..4.5).contains(&t).then(|| ah(-30.0, line[((t - 3.0) * 2.0) as usize]));
                for w in r.tick(t, &PolicyInputs { keys: keys.clone(), time_s: t, ..voice.unwrap_or(silence()) }, &live) {
                    live.set(w.target, w.cc, w.value);
                }
                for n in r.take_notes().into_iter().filter(|n| n.panel == 0) {
                    assert!(n.velocity == 0 || !keys.contains(&n.note), "{line:?}: the key held is struck again at {t} s");
                    if n.velocity > 0 { sounds.insert(n.note) } else { sounds.remove(&n.note) };
                }
                assert!(keys.is_empty() || sounds.contains(&55), "{line:?}: LEFT's key is dead at {t} s");
            }
            assert!(sounds.is_empty() && r.sounding().is_empty(), "{line:?}: {sounds:?} left sounding");
        }
    }

    /// Fingers never lift together. A chord let go from the bottom, 10 to 50 ms a key, rings on its
    /// own notes at its own pitch. Seen failing with the note read off the keys still down: a chord on
    /// E instead of C as the C went up.
    #[test]
    fn a_chord_let_go_key_by_key_rings_as_it_was() {
        use crate::settings::{SingKey, SingScale, Tonic};
        // C sharp is not in C major, so LEFT, which has that key, is bent onto the chord.
        let major = SingKey { tonic: Tonic::C, scale: SingScale::Major };
        for (low, key) in [(60, None), (61, Some(major))] {
            for gap in [0.01, 0.02, 0.03, 0.05] {
                let ticks = play(sing(|s| s.key = key), 260, move |t| {
                    let up = [(low, 1.5), (64, 1.5 + gap), (67, 1.5 + 2.0 * gap)];
                    PolicyInputs { keys: up.iter().filter(|(_, u)| t >= 0.5 && t < *u - 1e-9).map(|k| k.0).collect(), ..Default::default() }
                });
                let held = at(&ticks, 1.4);
                let fine = |t: &Tick| [0, 1, 2].map(|p| t.knob(p, panel::SG_FINE));
                assert_eq!(fine(held)[0].abs_diff(64) >= 50, key.is_some(), "LEFT is bent a semitone: {:?}", fine(held));
                for t in ticks.iter().filter(|t| t.t > 1.4) {
                    assert!(t.notes.is_empty() || t.notes == held.notes, "{low}, gap {gap}: {:?} at {}", t.notes, t.t);
                    assert_eq!(fine(t), fine(held), "{low}, gap {gap} at {}", t.t);
                }
            }
        }
    }

    /// The same notes however fast they come: at 6 to 12 a second, each let go half way to the next,
    /// the median note opens as far as one held note does. Seen failing with a mouth that always takes
    /// `DIP_S` to close, then opens from shut over half the time between presses, slowly at first, and
    /// shuts at a key up: 38 of 70 in Talkbox at 10 a second.
    #[test]
    fn quick_short_notes_are_as_loud_as_a_held_one() {
        for name in ["talkbox", "voice", "sing"] {
            let loud = |t: &Tick| t.volume(0).max(t.volume(1));
            let held = loud(at(&play(mode(name), 80, keys(&[(60, 0.2, 2.0)])), 0.7));
            for rate in [6.0, 8.0, 10.0, 12.0] {
                let ticks = play(mode(name), 500, |t| PolicyInputs { keys: if (t * rate).fract() < 0.5 { vec![60 + (t * rate) as u8 % 5] } else { vec![] }, ..Default::default() });
                let mut tops = vec![0; (5.0 * rate) as usize + 1];
                ticks.iter().for_each(|t| tops[(t.t * rate) as usize] = loud(t).max(tops[(t.t * rate) as usize]));
                tops.sort_unstable();
                let median = tops[tops.len() / 2];
                assert!(median >= held, "{name} at {rate} a second: {median} of {held}");
            }
        }
    }

    /// In Voice every note has a tone, down to 60 ms, whatever the seed, and the first press of a run
    /// has no "s". Seen failing with the "s" drawn for any press: the first one hissed;
    /// and with it drawn after a note of any length and a key up that shuts the mouth at once: a note
    /// of 60 ms had no tone.
    #[test]
    fn every_note_in_voice_has_a_tone() {
        for seed in 0..4 {
            for long in [0.06, 0.1, 0.15] {
                let spec = PolicySpec { sloppy: Some(Sloppy { on: false, amount_pct: 0, seed }), ..mode("voice") };
                let ticks = play(spec, 900, |t| PolicyInputs { keys: if t % 0.3 < long - 1e-9 { vec![60] } else { vec![] }, ..Default::default() });
                for note in ticks.chunks(30).skip(1) {
                    assert!(note.iter().any(|t| t.volume(0).max(t.volume(1)) > 40), "seed {seed}, {long} s: no tone at {}", note[0].t);
                }
                assert!(ticks[..20].iter().all(|t| t.volume(2) == 0), "seed {seed}: the first press hisses");
            }
        }
    }

    /// SENSITIVITY turned under a held key, to either end, leaves it as loud as it was. Seen failing
    /// with the mouth's legs drawn with `level_db` on them: LEFT went from 71 to 0 in one tick.
    #[test]
    fn the_sensitivity_turned_under_a_held_key_changes_nothing() {
        for name in ["talkbox", "sing", "match"] {
            for to in [-12.0, 24.0] {
                let mut r = Runner::new(Policy::new(mode(name)).unwrap());
                let (mut live, mut left) = (HardwarePatch::default(), Vec::new());
                for k in 1..500 {
                    if k == 150 {
                        r.replace(Policy::new(factory_at(name, to, SingChords::Steady).unwrap()).unwrap());
                    }
                    let t = f64::from(k) / TICK_HZ;
                    for w in r.tick(t, &PolicyInputs { keys: vec![60], time_s: t, ..Default::default() }, &live) {
                        live.set(w.target, w.cc, w.value);
                    }
                    left.push(live.get(CcTarget::Mixer, mixer::CH_VOLUME[0]));
                }
                let step = left[140..].windows(2).map(|w| w[0].abs_diff(w[1])).max().unwrap();
                // The level's own smoothing passes the maps' 18 dB on in a tick or two.
                assert!(step <= 12 && left[140..].iter().all(|&v| v > 50), "{name} to {to}: {step} CC in one tick, {:?}", left[140..].iter().min());
            }
        }
    }

    /// Sing holds LEFT at the level of the note it sings, and that level goes over with the lead too:
    /// short sung notes over a held key move no volume at once. Seen failing with `sung_level` left
    /// to the voice's step: LEFT moved 28 CC in one tick.
    #[test]
    fn short_sung_notes_over_a_held_key_make_no_jump() {
        let ticks = play(mode("sing"), 600, |t| {
            let sung = t >= 2.0 && t % 0.9 < 0.2;
            PolicyInputs { keys: vec![60], ..if sung { ah(-45.0, 52.0) } else { silence() } }
        });
        let (step, when) = ticks[150..].windows(2).map(|w| (w[0].volume(0).abs_diff(w[1].volume(0)), w[1].t)).max_by_key(|s| s.0).unwrap();
        assert!(step <= 20, "{step} CC in one tick at {when}");
    }

    /// PITCH acts on the keys: as sung a pressed note comes in from under its pitch and is there in
    /// `KEY_SCOOP_S`, corrected it starts on it, and a note that goes back to an older key starts
    /// straight either way. Seen failing with `key_scoop` at 0.
    #[test]
    fn a_key_scoops_as_sung_and_starts_straight_corrected() {
        use crate::policy::KEY_SCOOP_S;
        use crate::settings::SingPitch;
        let fine = |pitch: SingPitch, t: f64| at(&play(sing(|n| n.pitch = Some(pitch)), 260, keys(&[(60, 0.2, 2.5), (67, 1.0, 1.5)])), t).knob(0, panel::SG_FINE);
        for pressed in [0.2, 1.0] {
            let (first, there) = (fine(SingPitch::Sung, pressed + 0.01), fine(SingPitch::Sung, pressed + KEY_SCOOP_S + 0.05));
            assert!(there >= first + 10, "{first} to {there}");
            assert!(fine(SingPitch::Corrected, pressed + 0.01).abs_diff(there) <= 1);
        }
        assert!(fine(SingPitch::Sung, 1.57).abs_diff(fine(SingPitch::Corrected, 1.57)) <= 1);
    }

    /// The sensitivity is the mic's: the keys play the volumes as loud at either end of it. Seen
    /// failing with `level_db` left at 0 (talkbox).
    #[test]
    fn the_sensitivity_leaves_the_keys_as_loud() {
        for name in ["talkbox", "voice", "match", "sing"] {
            let loud = [-12.0, 6.0, 12.0].map(|s| {
                let ticks = play(factory_at(name, s, SingChords::Steady).unwrap(), 60, keys(&[(60, 0.1, 0.7)]));
                at(&ticks, 0.55).volume(0)
            });
            assert!(loud.iter().all(|v| v.abs_diff(loud[1]) <= 1), "{name}: {loud:?}");
        }
    }

    /// Sloppy loosens the presses by its own rule: later by at most `SLOPPY_LATE_MS`, and another
    /// opening each time, the same with the same seed. Off, every press starts on its tick. Seen
    /// failing with the lateness left out.
    #[test]
    fn sloppy_loosens_the_keys_voice() {
        let sung = |sloppy: Option<Sloppy>| {
            let (mut singer, voice) = (KeySinger::default(), KeyVoice::default());
            let (mut late, mut peaks) = (Vec::new(), Vec::new());
            for k in 0..2000 {
                let t = f64::from(k) / TICK_HZ;
                let said = singer.step(t, if t % 0.5 < 0.4 { &[60] } else { &[] }, &voice, sloppy);
                if said.is_some_and(|s| s.struck) {
                    late.push((t % 0.5 * 1000.0).round());
                }
                if (t % 0.5 - 0.35).abs() < 1e-6 {
                    peaks.push((said.unwrap().own_db * 100.0).round());
                }
            }
            (late, peaks)
        };
        let loose = |seed| Some(Sloppy { on: true, amount_pct: 100, seed });
        let (late, peaks) = sung(None);
        assert!(late.len() == 40 && late.iter().all(|&l| l == 0.0) && peaks[10..].iter().all(|&p| p == peaks[10]), "{late:?} {peaks:?}");
        let (late, peaks) = sung(loose(1));
        assert!(late.iter().any(|&l| l >= 20.0) && late.iter().all(|&l| l <= SLOPPY_LATE_MS + 10.0), "{late:?}");
        assert!(peaks[10..].iter().any(|p| (p - peaks[10]).abs() > 100.0), "{peaks:?}");
        assert_eq!(sung(loose(1)), sung(loose(1)));
        assert_ne!(sung(loose(1)).0, sung(loose(2)).0);
    }

    /// Fast playing speaks louder than a held key, up to the loudest and no further. Seen failing
    /// with `energy` at 0.
    #[test]
    fn faster_playing_speaks_louder() {
        let loudest = |every: f64| {
            let (mut singer, mut most) = (KeySinger::default(), f64::MIN);
            for k in 0..1000 {
                let t = f64::from(k) / TICK_HZ;
                let said = singer.step(t, if t % every < every * 0.8 { &[60] } else { &[] }, &KeyVoice::default(), None);
                most = most.max(said.map_or(f64::MIN, |s| s.own_db));
            }
            most
        };
        let (slow, fast) = (loudest(3.0), loudest(0.125));
        assert!((HELD_DB..HELD_DB + 1.0).contains(&slow) && (LOUD_DB - 1.0..=LOUD_DB).contains(&fast), "{slow} {fast}");
    }

    /// The bands of the vowels stand where a voice's did, dB under its level (2026-12-23, 29
    /// recordings), within 6.5 dB, and an "s" is no vowel's. Seen failing with the source's fall left out.
    #[test]
    fn the_model_has_a_voices_bands() {
        let measured = [(OO, -3.9, -24.4), (OPEN[0], -1.5, -16.0), (OPEN[1], -4.6, -8.7), (OPEN[2], -3.5, -12.3), (OPEN[3], -3.4, -9.0), (OPEN[4], -2.8, -9.8), (EE, -5.4, -22.8)];
        for (formants, low, middle) in measured {
            let said = Said { key: Some(60), struck: false, own_db: 0.0, formants, hiss: None };
            let (l, m) = (said.band_db(250.0, 900.0), said.band_db(900.0, 3000.0));
            assert!((l - low).abs() < 6.5 && (m - middle).abs() < 6.5, "{formants:?}: {l:.1} and {m:.1}");
        }
    }

    /// The spec is refused with the reason: out of range, or with no sung notes to read a loud level
    /// from. The five modes the voice opens carry one, and no other factory policy does.
    #[test]
    fn the_spec_is_checked_and_five_modes_carry_it() {
        let refused = |k: KeyVoice| Policy::new(PolicySpec { key_voice: Some(k), ..mode("talkbox") }).unwrap_err();
        assert!(refused(KeyVoice { level_db: Some(30.0), ..Default::default() }).contains("key_voice.level_db"));
        assert!(refused(KeyVoice { consonants: Some(1.5), ..Default::default() }).contains("key_voice.consonants"));
        let deaf = PolicySpec { sung_notes: None, ..mode("chirp") };
        assert!(Policy::new(PolicySpec { key_voice: Some(KeyVoice::default()), ..deaf }).unwrap_err().contains("key_voice needs sung_notes"));
        let with: Vec<&str> = crate::policy::FACTORY.into_iter().filter(|n| mode(n).key_voice.is_some()).collect();
        assert_eq!(with, ["talkbox", "match", "voice", "sing", "robot"]);
    }
}
