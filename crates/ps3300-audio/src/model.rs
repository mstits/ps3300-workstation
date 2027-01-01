//! The demo synth's sound: three panels of 128 keys each, every key with its own oscillator,
//! low-pass and envelope, then the panel's three resonators and its mixer level. It is for
//! playing the program with no PS-3300 on hand, and it is not the synth: nothing heard on it says
//! how a patch sounds on the real one.
//!
//! What it is given ([`PanelTone`]) is in physical units, and whoever drives it reads those from
//! the measured curves of the real unit (`ps3300_core::curves`), so a cutoff, an attack or a
//! resonator lands where it does there. These parts follow measurements in
//! `reference/measured-response.md`: the rectangles' duty, the triangle's harmonics, the filter's
//! -6 dB point, the resonators' Q. These are choices, with no measurement behind
//! them: the filter's slope (12 dB an octave), how far PEAK and EXPAND act, how far MG1 moves the
//! cutoff and MG2 the resonators. Patch cords, sample and hold, the general envelope, the
//! keyboard balances of volume and velocity are left out.
//!
//! It renders in blocks on the caller's thread and allocates nothing once built.

/// Panels.
pub const PANELS: usize = 3;
/// Keys a panel has here: every MIDI note.
pub const KEYS: usize = 128;
/// Frames between two looks at the slow parts: filter settings, resonators, levels.
const STEP: usize = 32;
/// One key's level before the mixer. Twelve keys at once stay under full scale.
const KEY_LEVEL: f32 = 0.07;
/// An envelope this low is silent, and its key stops costing anything.
const SILENT: f32 = 1.0e-4;
/// The resonators' measured Q, 3.7 to 4.7.
const RESO_Q: f32 = 4.0;

/// An oscillator's wave.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wave {
    /// The unit's triangle, with the even harmonics it measured.
    Triangle,
    Saw,
    /// A rectangle high for this part of its period.
    Pulse(f32),
    /// A rectangle whose width MG2 moves by the panel's `pwm_depth`.
    Pwm,
}

/// MG1's wave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lfo {
    Triangle,
    SawDown,
    SawUp,
    Square,
    Pink,
    White,
}

/// One panel's sound.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelTone {
    pub wave: Wave,
    /// 0 to 1.
    pub pwm_depth: f32,
    /// Semitones from the MIDI note: footage, COARSE and FINE together.
    pub transpose: f32,
    /// Cents on each pitch class, C first.
    pub temperament: [f32; 12],
    /// The filter's -6 dB point on each key, Hz.
    pub cutoff_hz: [f32; KEYS],
    /// The PEAK knob, 0 to 1.
    pub peak: f32,
    /// The EXPAND knob, 0 to 1.
    pub expand: f32,
    /// 10 to 90% rise, seconds.
    pub attack_s: f32,
    /// To -20 dB, seconds.
    pub decay_s: f32,
    /// Level held, 0 to 1 of full.
    pub sustain: f32,
    /// To -40 dB, seconds.
    pub release_s: f32,
    /// The resonators' peaks, Hz.
    pub reso_hz: [f32; 3],
    /// Their boost, dB.
    pub reso_db: f32,
    /// MG2 sweeps the resonators.
    pub reso_sweep: bool,
    pub mg1: Lfo,
    pub mg1_hz: f32,
    pub mg2_hz: f32,
    /// MG1's swing of the pitch each way, cents; negative turns it over.
    pub vibrato_cents: f32,
    /// MG1's swing of the cutoff each way, octaves.
    pub wah_octaves: f32,
    /// MG1's swing of the level each way, 0 to 1.
    pub tremolo: f32,
    /// The mixer channel, linear; 0 is off.
    pub level: f32,
}

impl Default for PanelTone {
    fn default() -> Self {
        Self {
            wave: Wave::Saw,
            pwm_depth: 0.5,
            transpose: 0.0,
            temperament: [0.0; 12],
            cutoff_hz: [4000.0; KEYS],
            peak: 0.0,
            expand: 0.0,
            attack_s: 0.01,
            decay_s: 0.5,
            sustain: 1.0,
            release_s: 0.05,
            reso_hz: [440.0, 1200.0, 3500.0],
            reso_db: 0.0,
            reso_sweep: false,
            mg1: Lfo::Triangle,
            mg1_hz: 4.0,
            mg2_hz: 5.8,
            vibrato_cents: 0.0,
            wah_octaves: 0.0,
            tremolo: 0.0,
            level: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    Attack,
    Hold,
    Release,
    /// Gone in a few milliseconds: All Sound Off.
    Cut,
}

#[derive(Debug, Clone, Copy)]
struct Key {
    stage: Stage,
    phase: f32,
    env: f32,
    /// The low-pass's two states.
    s1: f32,
    s2: f32,
}

/// A band-pass, one resonator.
#[derive(Debug, Clone, Copy, Default)]
struct Band {
    s1: f32,
    s2: f32,
}

/// A state-variable filter's settings at one frequency and Q (Simper's form).
#[derive(Debug, Clone, Copy)]
struct Svf {
    a1: f32,
    a2: f32,
    a3: f32,
    k: f32,
}

impl Svf {
    fn at(hz: f32, q: f32, rate: f32) -> Self {
        let g = (std::f32::consts::PI * hz.clamp(16.0, 0.45 * rate) / rate).tan();
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        Self { a1, a2: g * a1, a3: g * g * a1, k }
    }

    /// (band, low) of `x`.
    #[inline]
    fn run(&self, x: f32, s1: &mut f32, s2: &mut f32) -> (f32, f32) {
        let v3 = x - *s2;
        let v1 = self.a1 * *s1 + self.a2 * v3;
        let v2 = *s2 + self.a2 * *s1 + self.a3 * v3;
        *s1 = 2.0 * v1 - *s1;
        *s2 = 2.0 * v2 - *s2;
        (v1 * self.k, v2)
    }
}

struct Panel {
    tone: PanelTone,
    keys: [Key; KEYS],
    bands: [Band; 3],
    mg1: f32,
    mg2: f32,
    pink: f32,
    level: f32,
}

/// The instrument at one sample rate.
pub struct Model {
    rate: f32,
    panels: [Panel; PANELS],
    triangle: [f32; TABLE + 1],
    noise: u32,
}

const TABLE: usize = 1024;

/// The unit's triangle over one period, from its measured harmonics: 2 to 5 at -13.4, -32.8,
/// -23.7 and -30.2 dB under the first.
fn triangle() -> [f32; TABLE + 1] {
    let levels = [0.0f32, -13.4, -32.8, -23.7, -30.2].map(|db| 10f32.powf(db / 20.0));
    std::array::from_fn(|i| {
        let t = std::f32::consts::TAU * i as f32 / TABLE as f32;
        levels.iter().enumerate().map(|(h, a)| a * ((h + 1) as f32 * t).sin()).sum()
    })
}

/// What a step in a wave must be rounded by, `t` of a period after it, at `dt` periods a sample.
#[inline]
fn blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

#[inline]
fn saw(t: f32, dt: f32) -> f32 {
    2.0 * t - 1.0 - blep(t, dt)
}

/// Held under full scale: straight up to half, then bending.
#[inline]
fn soften(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.5 { x } else { (0.5 + 0.45 * ((a - 0.5) / 0.45).tanh()).copysign(x) }
}

impl Model {
    pub fn new(sample_rate: u32) -> Self {
        // The keys of one divide-down oscillator bank never start in step, so neither do these.
        let keys = |p: usize| std::array::from_fn(|k| Key { stage: Stage::Idle, phase: ((p * KEYS + k) as f32 * 0.618_034).fract(), env: 0.0, s1: 0.0, s2: 0.0 });
        Self {
            rate: sample_rate as f32,
            panels: std::array::from_fn(|p| Panel {
                tone: PanelTone::default(),
                keys: keys(p),
                bands: [Band::default(); 3],
                mg1: 0.0,
                mg2: 0.0,
                pink: 0.0,
                level: 0.0,
            }),
            triangle: triangle(),
            noise: 0x9E37_79B9,
        }
    }

    /// Give `panel` a new sound; keys that sound take it as they are.
    pub fn set_tone(&mut self, panel: usize, tone: PanelTone) {
        if let Some(p) = self.panels.get_mut(panel) {
            p.tone = tone;
        }
    }

    pub fn note_on(&mut self, panel: usize, note: u8) {
        if let Some(k) = self.key(panel, note) {
            if k.stage == Stage::Idle {
                (k.s1, k.s2, k.env) = (0.0, 0.0, 0.0);
            }
            k.stage = Stage::Attack;
        }
    }

    pub fn note_off(&mut self, panel: usize, note: u8) {
        if let Some(k) = self.key(panel, note)
            && matches!(k.stage, Stage::Attack | Stage::Hold)
        {
            k.stage = Stage::Release;
        }
    }

    /// Let go of every key on `panel`; `at_once` ends the sound too.
    pub fn all_off(&mut self, panel: usize, at_once: bool) {
        let Some(p) = self.panels.get_mut(panel) else { return };
        for k in p.keys.iter_mut().filter(|k| k.stage != Stage::Idle) {
            k.stage = if at_once { Stage::Cut } else { Stage::Release };
        }
    }

    /// How many keys sound, release tails included.
    pub fn sounding(&self) -> usize {
        self.panels.iter().flat_map(|p| &p.keys).filter(|k| k.stage != Stage::Idle).count()
    }

    fn key(&mut self, panel: usize, note: u8) -> Option<&mut Key> {
        self.panels.get_mut(panel)?.keys.get_mut(usize::from(note))
    }

    /// Fill `out` with the next samples, mono.
    pub fn render(&mut self, out: &mut [f32]) {
        for block in out.chunks_mut(STEP) {
            block.fill(0.0);
            for p in &mut self.panels {
                p.add(block, self.rate, &self.triangle, &mut self.noise);
            }
            for x in block {
                *x = soften(*x);
            }
        }
    }
}

impl Panel {
    /// Add the next `block` (at most [`STEP`] frames) of this panel.
    fn add(&mut self, block: &mut [f32], rate: f32, triangle: &[f32; TABLE + 1], noise: &mut u32) {
        let n = block.len();
        let t = &self.tone;
        let mut white = || {
            *noise ^= *noise << 13;
            *noise ^= *noise >> 17;
            *noise ^= *noise << 5;
            *noise as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        // MG1 sample by sample: it runs to 1.9 kHz.
        let mut mg1 = [0.0f32; STEP];
        for m in &mut mg1[..n] {
            let at = self.mg1;
            *m = match t.mg1 {
                Lfo::Triangle => 1.0 - 4.0 * (at - 0.5).abs(),
                Lfo::SawDown => 1.0 - 2.0 * at,
                Lfo::SawUp => 2.0 * at - 1.0,
                Lfo::Square => if at < 0.5 { 1.0 } else { -1.0 },
                Lfo::White => white(),
                Lfo::Pink => {
                    self.pink += 0.002 * (white() - self.pink);
                    (self.pink * 20.0).clamp(-1.0, 1.0)
                }
            };
            self.mg1 = (at + t.mg1_hz / rate).fract();
        }
        self.mg2 = (self.mg2 + t.mg2_hz * n as f32 / rate).fract();
        let mg2 = 1.0 - 4.0 * (self.mg2 - 0.5).abs();
        let mut bend = [1.0f32; STEP];
        if t.vibrato_cents != 0.0 {
            for (b, m) in bend[..n].iter_mut().zip(&mg1) {
                *b = (m * t.vibrato_cents / 1200.0).exp2();
            }
        }
        let duty = match t.wave {
            Wave::Pulse(d) => d,
            _ => 0.5 + 0.45 * t.pwm_depth * mg2,
        };
        // PEAK is mild on the unit: up to half it adds under 1 dB.
        let q = 0.5 + 3.0 * t.peak.powi(4);
        // EXPAND closes the filter as the envelope falls, and is not heard below about half.
        let closing = 10.0 * (t.expand - 0.45).max(0.0);
        let wah = t.wah_octaves * mg1[n / 2];
        let rise = 0.8 / (t.attack_s.max(0.001) * rate);
        // -20 dB and -40 dB: 2.303 and 4.605 time constants.
        let fall = 1.0 - (-2.303 / (t.decay_s.max(0.01) * rate)).exp();
        let release = 1.0 - (-4.605 / (t.release_s.max(0.005) * rate)).exp();
        let cut = 1.0 - (-1.0 / (0.002 * rate)).exp();

        let mut dry = [0.0f32; STEP];
        for (note, k) in self.keys.iter_mut().enumerate() {
            if k.stage == Stage::Idle {
                continue;
            }
            let cents = t.temperament[note % 12];
            let hz = 440.0 * ((note as f32 - 69.0 + t.transpose + cents / 100.0) / 12.0).exp2();
            let step = hz / rate;
            let filter = Svf::at(t.cutoff_hz[note] * (wah - closing * (1.0 - k.env)).exp2(), q, rate);
            for (y, b) in dry[..n].iter_mut().zip(&bend) {
                let dt = (step * b).min(0.45);
                let x = match t.wave {
                    Wave::Saw => saw(k.phase, dt),
                    Wave::Triangle => {
                        let at = k.phase * TABLE as f32;
                        let i = (at as usize).min(TABLE - 1);
                        triangle[i] + (at - i as f32) * (triangle[i + 1] - triangle[i])
                    }
                    Wave::Pulse(_) | Wave::Pwm => {
                        let other = k.phase + duty;
                        saw(k.phase, dt) - saw(if other >= 1.0 { other - 1.0 } else { other }, dt)
                    }
                };
                k.phase += dt;
                if k.phase >= 1.0 {
                    k.phase -= 1.0;
                }
                match k.stage {
                    Stage::Attack => {
                        k.env += rise;
                        if k.env >= 1.0 {
                            k.env = 1.0;
                            k.stage = Stage::Hold;
                        }
                    }
                    Stage::Hold => k.env += fall * (t.sustain - k.env),
                    Stage::Release => k.env -= release * k.env,
                    Stage::Cut => k.env -= cut * k.env,
                    Stage::Idle => {}
                }
                let (_, low) = filter.run(x, &mut k.s1, &mut k.s2);
                *y += low * k.env;
            }
            if matches!(k.stage, Stage::Release | Stage::Cut) && k.env < SILENT {
                k.stage = Stage::Idle;
            }
        }

        let gain = 10f32.powf(t.reso_db / 20.0) - 1.0;
        let sweep = if t.reso_sweep { (0.7 * mg2).exp2() } else { 1.0 };
        let bands = t.reso_hz.map(|hz| Svf::at(hz * sweep, RESO_Q, rate));
        let ramp = (t.level - self.level) / n as f32;
        for (i, out) in block.iter_mut().enumerate() {
            let x = dry[i];
            let mut y = x;
            for (b, f) in self.bands.iter_mut().zip(&bands) {
                y += gain * f.run(x, &mut b.s1, &mut b.s2).0;
            }
            self.level += ramp;
            *out += KEY_LEVEL * self.level * (1.0 + t.tremolo * mg1[i]) * y;
        }
        self.level = t.level;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// The level of `hz` in `x`, as an amplitude, through a Hann window.
    fn tone(x: &[f32], hz: f32) -> f32 {
        let n = x.len() as f32;
        let (mut c, mut s) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            let w = 1.0 - (std::f32::consts::TAU * i as f32 / n).cos();
            let t = std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(RATE);
            c += f64::from(v * w) * t.cos();
            s += f64::from(v * w) * t.sin();
        }
        (2.0 * c.hypot(s) / f64::from(n)) as f32
    }

    fn db(a: f32) -> f32 {
        20.0 * a.max(1.0e-9).log10()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn open() -> PanelTone {
        PanelTone { cutoff_hz: [20_000.0; KEYS], attack_s: 0.002, ..PanelTone::default() }
    }

    fn held(tone: PanelTone, note: u8, seconds: f32) -> Vec<f32> {
        let mut m = Model::new(RATE);
        m.set_tone(0, tone);
        m.note_on(0, note);
        let mut out = vec![0.0; (seconds * RATE as f32) as usize];
        m.render(&mut out);
        out
    }

    /// Seen failing with `transpose` left out of the pitch: the note read an octave high.
    #[test]
    fn a_key_sounds_at_its_pitch_and_the_transpose_moves_it() {
        let take = held(PanelTone { transpose: -12.0, ..open() }, 69, 1.0);
        assert!(db(tone(&take[9600..], 220.0)) - db(tone(&take[9600..], 110.0)) > 40.0, "220 Hz is the lowest partial");
        assert!(db(tone(&take[9600..], 220.0)) > -30.0, "and it sounds: {}", db(tone(&take[9600..], 220.0)));
    }

    /// The filter's point is where the unit's curves were read: 6 dB down. Seen failing at Q 0.707,
    /// which is 3 dB down there.
    #[test]
    fn the_filter_is_6_db_down_at_the_cutoff() {
        let (shut, wide) = (held(PanelTone { cutoff_hz: [1100.0; KEYS], ..open() }, 57, 1.0), held(open(), 57, 1.0));
        let drop = db(tone(&wide[9600..], 1100.0)) - db(tone(&shut[9600..], 1100.0));
        assert!((drop - 6.0).abs() < 0.5, "{drop} dB down at the fifth harmonic");
    }

    /// Release to -40 dB in its time, and a key that is done costs nothing. Seen failing with the
    /// idle step left out.
    #[test]
    fn a_released_key_falls_40_db_in_its_time_and_stops() {
        let mut m = Model::new(RATE);
        m.set_tone(0, PanelTone { release_s: 0.2, ..open() });
        m.note_on(0, 60);
        let mut x = vec![0.0; 24_000];
        m.render(&mut x);
        let full = rms(&x[12_000..]);
        m.note_off(0, 60);
        let mut tail = vec![0.0; 24_000];
        m.render(&mut tail);
        let fell = db(rms(&tail[9_120..10_080])) - db(full);
        assert!((fell + 40.0).abs() < 2.0, "{fell} dB at 0.2 s");
        assert_eq!(m.sounding(), 0);
        let mut after = vec![1.0; 64];
        m.render(&mut after);
        assert!(rms(&after) < 1.0e-5, "silence after it");
    }

    /// A resonator lifts its band by what it was given. Seen failing with the gain not brought
    /// down by the dry sound's 1.
    #[test]
    fn a_resonator_lifts_its_band() {
        let reso = PanelTone { reso_hz: [1100.0, 9000.0, 9000.0], reso_db: 12.0, ..open() };
        let (with, without) = (held(reso, 57, 1.0), held(open(), 57, 1.0));
        let lift = db(tone(&with[9600..], 1100.0)) - db(tone(&without[9600..], 1100.0));
        assert!((lift - 12.0).abs() < 0.8, "{lift} dB");
    }

    /// Every key of every panel down stays inside full scale, and All Sound Off ends it at once.
    /// Seen failing with `soften` switched off.
    #[test]
    fn every_key_at_once_stays_under_full_scale_and_is_cut() {
        let mut m = Model::new(RATE);
        for p in 0..PANELS {
            m.set_tone(p, open());
            for k in 36..84 {
                m.note_on(p, k);
            }
        }
        assert_eq!(m.sounding(), 144);
        let mut x = vec![0.0; 24_000];
        m.render(&mut x);
        let peak = x.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!(peak > 0.5 && peak < 1.0, "{peak}");
        for p in 0..PANELS {
            m.all_off(p, true);
        }
        m.render(&mut x[..2_400]);
        assert_eq!(m.sounding(), 0, "gone within 50 ms");
    }

    /// MG1 swings the pitch by the cents given, each way. Seen failing with the swing halved.
    #[test]
    fn mg1_swings_the_pitch_by_its_cents() {
        let square = PanelTone { wave: Wave::Triangle, mg1: Lfo::Square, mg1_hz: 0.5, vibrato_cents: 100.0, ..open() };
        let x = held(square, 69, 2.0);
        let (up, down) = (&x[4_800..43_200], &x[52_800..91_200]);
        for (part, hz) in [(up, 466.16), (down, 415.30)] {
            assert!(db(tone(part, hz)) - db(tone(part, 440.0)) > 30.0, "{hz} Hz");
        }
    }
}
