//! Sidebands of frequency modulation on a held carrier: where the carrier sits, how far apart the
//! sidebands are (the modulator's rate), how loud each order is, and whether the rate is a
//! harmonic ratio of the carrier.
//!
//! FM puts lines at `carrier + n * rate` for every whole n. The reader takes one spectrum of the
//! held span (Hann window, zero-padded four times), finds its lines, and pairs every line below
//! the carrier's neighbourhood with every line above it. The pairs of one FM structure all share
//! a midpoint, the carrier, whatever their levels. The pairs are matched to lines, not to a carrier
//! estimate: an estimate a fraction of a hertz off once left the sides of 1.2 to 1.9 kHz pairs
//! 0.5 Hz apart around it, and a search for exact mirror bins missed them
//! (`scripts/measure/spike_mg1_rate.py`, `reference/measured-response.md`, spike e).
//!
//! The carrier is a line itself: one within [`CARRIER_CHOICE_DB`] of the strongest line within
//! [`CARRIER_WINDOW_SEMITONES`] of the expected pitch. Among those, it is the line the most
//! level-symmetric pairs agree on. A midpoint with no line on it cannot win: on the synth
//! (2026-12-10) a nearly closed filter left folded lines and filtered upper lines paired about
//! 217.42 Hz at -75 dBFS, beside the real carrier at 228.61 Hz and -40.5 dBFS, and in a chord the
//! carriers at 222.52 and 298.32 Hz paired about 260.4 Hz. Lines of the other keys of a chord
//! (their carriers and the sidebands about them) are left out when they are named
//! ([`OtherKeys`]), except where the key read has a line of its own: at a harmonic rate in a
//! consonant chord the combs run through each other, and leaving out every shared line once took
//! the key's own carrier with them. A side on a shared line still reads as missing, since its level
//! is two keys'. A reading is trusted only when its carrier stands
//! [`MIN_CARRIER_OVER_FLOOR_DB`] over the floor and no more than [`MAX_CARRIER_UNDER_DB`] under the
//! strongest line read; a depth-0 take on the synth was once trusted with its carrier under the
//! floor.
//!
//! A sideband's level is the highest local peak within half a bin (of the unpadded spectrum) of
//! where the order puts it, so the lobe of a line a bin or two away cannot stand in for it.
//!
//! The rate is the smallest strong spacing (within [`WITHIN_DB`] of the strongest pair) of which
//! every strong spacing above it is a whole multiple. The multiple is capped at [`MAX_ORDER`]: the
//! match tolerance grows with the ratio, so without a cap a 6 Hz line "explained" a 425 Hz one at
//! ratio 70.8 on the 2026-12-09 take. Strong spacings under the rate, or above it and not
//! explained, are listed and leave the reading untrusted.
//!
//! The reader looks only at spacings under 0.9 of the carrier. Past that the lower sidebands fold
//! through 0 Hz onto the upper ones and the pairs no longer share a midpoint.

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::Serialize;

/// Highest sideband order a spacing may explain, and the most orders reported.
pub const MAX_ORDER: u32 = 10;
/// A pair counts as strong within this many dB of the strongest pair.
pub const WITHIN_DB: f64 = 12.0;
/// Relative tolerance on a spacing ratio, as in `spike_mg1_rate.py`; the order cap bounds it.
pub const EXPLAIN_TOL: f64 = 0.03;
/// Smallest spacing read, Hz.
pub const MIN_SPACING_HZ: f64 = 3.0;
/// A rate under this reads as vibrato, not as a timbre.
pub const AUDIO_RATE_HZ: f64 = 20.0;
/// Largest denominator of a ratio called harmonic: the common fundamental stays at or above a
/// sixth of the carrier.
pub const MAX_DENOMINATOR: u32 = 6;
/// A ratio within this many cents of p/q is harmonic.
pub const HARMONIC_CENTS: f64 = 5.0;
/// Largest spacing read, as a fraction of the carrier.
pub const MAX_SPACING_OF_CARRIER: f64 = 0.9;
/// Shortest span read, seconds.
pub const MIN_SPAN_S: f64 = 1.0;
/// Longest span read; a longer one is read over its middle.
pub const MAX_SPAN_S: f64 = 2.0;
/// The carrier is searched this far either side of the hint.
pub const CARRIER_WINDOW_SEMITONES: f64 = 2.0;
/// The carrier is chosen from lines within this many dB of the strongest line in its window.
pub const CARRIER_CHOICE_DB: f64 = 20.0;
/// A trusted carrier stands this far over the region's median...
pub const MIN_CARRIER_OVER_FLOOR_DB: f64 = 20.0;
/// ...and no further than this under the strongest line read.
pub const MAX_CARRIER_UNDER_DB: f64 = 30.0;
/// A sideband's level is a local peak within this many bins of the unpadded spectrum of its place.
const PEAK_BINS: f64 = 0.5;
/// In a chord each key's carrier is the strongest line within this many cents of its expected
/// pitch times the ratio all the keys share; under half a semitone, so neighbours stay apart.
const KEY_MATCH_CENTS: f64 = 30.0;
/// Another key's line is left out within this many bins of the unpadded spectrum of its place.
const OTHER_BINS: f64 = 1.0;
/// A line within this many bins of the unpadded spectrum of the key read's own carrier or comb is
/// kept, though it is on another key's comb too: a Hann main lobe is 2 bins either side, so two
/// lines nearer than that read as one, and it is partly the key's own.
const OWN_BINS: f64 = 2.0;
/// Each order out adds this many bins to either, once the key's first sideband gives its spacing.
const OTHER_ORDER_BINS: f64 = 0.25;
/// Another key's comb is followed out while its place is known to an eighth of the rate.
const OTHER_COMB_SHARE: f64 = 0.125;
const PAD: usize = 4;
/// A line stands this far over the spectrum `SIDE_BINS` either side of it.
const PROMINENCE_DB: f64 = 6.0;
/// In bins of the unpadded spectrum, where a Hann main lobe is 2 bins either side.
const SIDE_BINS: f64 = 1.5;
/// Lines more than this far under the strongest in the region are not read.
const DYNAMIC_RANGE_DB: f64 = 70.0;
/// Lines less than this far over the region's median are not read.
const OVER_FLOOR_DB: f64 = 10.0;
/// A trusted rate's pair stands this far over the region's median...
const MIN_MARGIN_DB: f64 = 10.0;
/// ...and no further under the carrier line than this.
const MIN_PAIR_DB: f64 = -50.0;
/// Spacings closer than this many bins of the unpadded spectrum are a line's own side lobes: a
/// Hann side lobe falls from -31.5 dB at 2.5 bins by 18 dB an octave, under the 70 dB read here
/// past 11 bins.
const MIN_SPACING_BINS: f64 = 11.0;
/// Pairs agree on a midpoint within this many bins of the unpadded spectrum.
const MATCH_BINS: f64 = 0.375;
/// A sideband is reported when it stands this far over the region's median.
const REPORT_OVER_FLOOR_DB: f64 = 6.0;
const LOWEST_LINE_HZ: f64 = 10.0;

/// Where to look for the spacing, Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SidebandSearch {
    pub min_hz: f64,
    pub max_hz: f64,
}

/// What the ratio of rate to carrier makes of the sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RatioKind {
    /// Every line sits on the harmonic series of `carrier / q`.
    Harmonic,
    /// The lines share no fundamental at or above a sixth of the carrier.
    Inharmonic,
    /// The rate is under 20 Hz: heard as vibrato, not as sidebands.
    SubAudio,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct RatioClass {
    pub kind: RatioKind,
    /// Rate over carrier.
    pub ratio: f64,
    /// The nearest p/q with q up to 6, as [p, q]; none for a sub-audio rate.
    pub nearest: Option<[u32; 2]>,
    /// Cents from that p/q to the ratio.
    pub off_cents: Option<f64>,
    /// carrier / q, when harmonic.
    pub common_fundamental_hz: Option<f64>,
}

/// Classify a rate against a carrier.
pub fn classify(rate_hz: f64, carrier_hz: f64) -> RatioClass {
    let ratio = rate_hz / carrier_hz;
    if rate_hz < AUDIO_RATE_HZ {
        return RatioClass { kind: RatioKind::SubAudio, ratio, nearest: None, off_cents: None, common_fundamental_hz: None };
    }
    let mut best: Option<([u32; 2], f64)> = None;
    for q in 1..=MAX_DENOMINATOR {
        let p = (ratio * f64::from(q)).round().max(1.0) as u32;
        let off = 1200.0 * (ratio / (f64::from(p) / f64::from(q))).log2();
        if best.is_none_or(|(_, b)| off.abs() < b.abs() - 1e-9) {
            best = Some(([p, q], off));
        }
    }
    let ([p, q], off) = best.unwrap_or(([1, 1], 0.0));
    let harmonic = off.abs() <= HARMONIC_CENTS;
    RatioClass {
        kind: if harmonic { RatioKind::Harmonic } else { RatioKind::Inharmonic },
        ratio,
        nearest: Some([p, q]),
        off_cents: Some(off),
        common_fundamental_hz: harmonic.then(|| carrier_hz / f64::from(q)),
    }
}

/// One sideband order, levels in dB re the carrier line. A side is None when it is out of range,
/// when no local peak within half a bin of its place stands over the region's floor, or when its
/// place is on another key's line.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SidebandOrder {
    pub order: u32,
    pub lower_hz: Option<f64>,
    pub upper_hz: f64,
    pub lower_db: Option<f64>,
    pub upper_db: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SidebandReading {
    /// The midpoint the sideband pairs share, on the carrier line.
    pub carrier_hz: f64,
    /// The carrier line's level, dBFS (amplitude of a sine).
    pub carrier_dbfs: f64,
    /// The strongest line read (the carrier's window and its sidebands' region), Hz.
    pub strongest_line_hz: f64,
    /// That line's level, dB re the carrier line: 0 when the carrier is the strongest.
    pub strongest_line_db: f64,
    /// Lines left out as other keys' carriers and sidebands, Hz.
    pub other_keys_lines_hz: Vec<f64>,
    /// The modulator's rate.
    pub spacing_hz: f64,
    /// Orders 1 up, while either side stands over the floor (order 1 always).
    pub sidebands: Vec<SidebandOrder>,
    /// The median of the region around the carrier, dB re the carrier line.
    pub floor_db: f64,
    /// The rate's pair over that floor, dB.
    pub margin_db: f64,
    /// Strong spacings the rate does not explain, Hz.
    pub unexplained_hz: Vec<f64>,
    /// Pairs that agreed on the carrier.
    pub pairs: usize,
    pub trusted: bool,
    pub why_untrusted: Option<String>,
    pub ratio: RatioClass,
}

struct Spectrum {
    /// Padded bin, Hz.
    df: f64,
    /// Padded bins to one bin of the unpadded spectrum (4 or more).
    per_bin: f64,
    db: Vec<f64>,
}

/// Amplitude spectrum in dB: a sine of amplitude A at a bin centre reads 20 log10 A.
fn spectrum(x: &[f32], sample_rate: u32) -> Spectrum {
    let n = x.len();
    let len = (n * PAD).next_power_of_two();
    let per_bin = len as f64 / n as f64;
    let w: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()).collect();
    let norm = 2.0 / w.iter().sum::<f64>();
    let mut buf: Vec<Complex<f64>> = vec![Complex::new(0.0, 0.0); len];
    for (b, (&v, &wi)) in buf.iter_mut().zip(x.iter().zip(&w)) {
        *b = Complex::new(f64::from(v) * wi, 0.0);
    }
    FftPlanner::new().plan_fft_forward(len).process(&mut buf);
    let db = buf[..len / 2].iter().map(|c| 20.0 * (c.norm() * norm + 1e-20).log10()).collect();
    Spectrum { df: f64::from(sample_rate) / len as f64, per_bin, db }
}

#[derive(Debug, Clone, Copy)]
struct Line {
    hz: f64,
    db: f64,
}

impl Spectrum {
    fn bin(&self, hz: f64) -> usize {
        ((hz / self.df).round().max(0.0) as usize).min(self.db.len().saturating_sub(1))
    }

    /// Padded bins in `bins` bins of the unpadded spectrum.
    fn padded(&self, bins: f64) -> usize {
        (bins * self.per_bin).round().max(1.0) as usize
    }

    /// The peak at padded bin `k`, refined by a parabola through it and its two neighbours.
    fn refine(&self, k: usize) -> Line {
        let (a, v, c) = (self.db[k - 1], self.db[k], self.db[k + 1]);
        let den = a - 2.0 * v + c;
        let delta = if den.abs() > 1e-12 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 };
        Line { hz: (k as f64 + delta) * self.df, db: v - 0.25 * (a - c) * delta }
    }

    fn is_peak(&self, k: usize) -> bool {
        k >= 1 && k + 1 < self.db.len() && self.db[k] >= self.db[k - 1] && self.db[k] > self.db[k + 1]
    }

    /// The level of the highest local peak within `half` padded bins of `hz`, or None when the
    /// spectrum there only slopes, as it does on the lobe of a line further off.
    fn peak_near(&self, hz: f64, half: usize) -> Option<f64> {
        let k = self.bin(hz);
        (k.saturating_sub(half)..=k + half).filter(|&j| self.is_peak(j)).map(|j| self.refine(j).db).max_by(f64::total_cmp)
    }

    fn median(&self, lo: usize, hi: usize) -> f64 {
        let mut v: Vec<f64> = self.db[lo..hi.max(lo + 1).min(self.db.len())].to_vec();
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(f64::NEG_INFINITY)
    }

    /// Lines in bins lo..hi at or above `min_db`, each refined by a parabola through its bin and
    /// its two neighbours.
    fn lines(&self, lo: usize, hi: usize, min_db: f64) -> Vec<Line> {
        let d = &self.db;
        let side = self.padded(SIDE_BINS);
        let (lo, hi) = (lo.max(side), hi.min(d.len().saturating_sub(side)));
        let mut out = Vec::new();
        for k in lo..hi {
            let v = d[k];
            if v < min_db || v < d[k - 1] || v <= d[k + 1] || v - d[k - side].max(d[k + side]) <= PROMINENCE_DB {
                continue;
            }
            out.push(self.refine(k));
        }
        out
    }
}

#[derive(Debug, Clone, Copy)]
struct Pair {
    mid: f64,
    half: f64,
    /// The weaker side, dBFS.
    db: f64,
    /// The stronger side, dBFS.
    loud_db: f64,
}

impl Pair {
    fn amp(&self) -> f64 {
        10f64.powf(self.db / 20.0)
    }

    /// The weaker side's amplitude times its share of the stronger: high for a pair of equal
    /// lines, low for two unequal ones. Pairs about the carrier are near equal; pairs about the
    /// point half way to a sideband (carrier and sideband, sideband and the next) are not.
    fn symmetry(&self) -> f64 {
        self.amp() * 10f64.powf((self.db - self.loud_db) / 20.0)
    }
}

/// Other keys sounding in the same take: their lines are left out of one key's reading, except
/// those on the key's own carrier or comb.
#[derive(Debug, Clone, Copy, Default)]
pub struct OtherKeys<'a> {
    /// The other keys' expected carriers, Hz. All the keys, the one read included, are found
    /// together: the ratio from expected to sounding that puts the most amplitude on lines near
    /// every key's expected pitch, and each key's line within 30 cents of its pitch times that ratio.
    pub carriers_hz: &'a [f64],
    /// The rate their sidebands are spaced by, as set, Hz; 0 leaves out their carriers alone.
    pub rate_hz: f64,
}

/// Places of a chord's lines, each with how far either side of it a line belongs there.
#[derive(Debug, Default)]
struct KeyPlaces {
    /// The other keys' carriers and combs.
    theirs: Vec<(f64, f64)>,
    /// The key read's own carrier and comb, found the same way.
    ours: Vec<(f64, f64)>,
}

impl KeyPlaces {
    fn on(places: &[(f64, f64)], hz: f64) -> bool {
        places.iter().any(|&(at, tol)| (hz - at).abs() <= tol)
    }

    /// On another key's line, whether or not the key read has a line there too.
    fn shared_or_theirs(&self, hz: f64) -> bool {
        Self::on(&self.theirs, hz)
    }

    /// On another key's line and on none of the key read's own: such a line is left out. At a
    /// harmonic rate in a consonant chord the combs run through each other, and a line on both is
    /// kept, or the key's own carrier would go with the other key's comb.
    fn only_theirs(&self, hz: f64) -> bool {
        Self::on(&self.theirs, hz) && !Self::on(&self.ours, hz)
    }
}

/// Places of other keys' lines and of the key read's own, each with how far either side of it a
/// line is that key's.
fn other_keys_places(s: &Spectrum, others: OtherKeys<'_>, hint: f64, min_db: f64, bin_hz: f64) -> KeyPlaces {
    let w = 2f64.powf(CARRIER_WINDOW_SEMITONES / 12.0);
    let strongest = |lo: f64, hi: f64| s.lines(s.bin(lo.max(LOWEST_LINE_HZ)), s.bin(hi) + 1, min_db).into_iter().max_by(|a, b| a.db.total_cmp(&b.db));
    // Every key is off its expected pitch by about one ratio (the bend's rise and the panel's
    // tuning), so the keys are found together: the ratio that puts the most amplitude on lines
    // within KEY_MATCH_CENTS of every key's expected pitch.
    let keys: Vec<f64> = std::iter::once(hint).chain(others.carriers_hz.iter().copied().filter(|e| e.is_finite() && *e > 0.0)).collect();
    if keys.len() < 2 {
        return KeyPlaces::default();
    }
    let near: Vec<Vec<Line>> = keys.iter().map(|&e| s.lines(s.bin(e / w), s.bin(e * w) + 1, min_db)).collect();
    let span = KEY_MATCH_CENTS / 1200.0;
    let at = |k: usize, ratio: f64| near[k].iter().copied().filter(|l| (l.hz / (ratio * keys[k])).log2().abs() <= span).max_by(|a, b| a.db.total_cmp(&b.db));
    let score = |ratio: f64| (0..keys.len()).filter_map(|k| at(k, ratio)).map(|l| 10f64.powf(l.db / 20.0)).sum::<f64>();
    let candidates = near.iter().zip(&keys).flat_map(|(ls, &e)| ls.iter().map(move |l| l.hz / e));
    let Some(ratio) = candidates.max_by(|a, b| score(*a).total_cmp(&score(*b))) else {
        return KeyPlaces::default();
    };
    let mut out = KeyPlaces::default();
    for k in 0..keys.len() {
        let Some(c) = at(k, ratio) else { continue };
        let places = if k == 0 { &mut out.ours } else { &mut out.theirs };
        let tol = if k == 0 { OWN_BINS } else { OTHER_BINS } * bin_hz;
        places.push((c.hz, tol));
        let rate = others.rate_hz;
        if !(rate.is_finite() && rate > 0.0) {
            continue;
        }
        // Their spacing from their first sideband, the stronger side within EXPLAIN_TOL of the rate set.
        let side = [strongest(c.hz - rate * (1.0 + EXPLAIN_TOL), c.hz - rate * (1.0 - EXPLAIN_TOL)), strongest(c.hz + rate * (1.0 - EXPLAIN_TOL), c.hz + rate * (1.0 + EXPLAIN_TOL))]
            .into_iter()
            .flatten()
            .max_by(|a, b| a.db.total_cmp(&b.db));
        let (spacing, per_order) = side.map_or((rate, EXPLAIN_TOL * rate), |l| ((l.hz - c.hz).abs(), OTHER_ORDER_BINS * bin_hz));
        for n in 1..=MAX_ORDER {
            let t = tol + f64::from(n) * per_order;
            if t > OTHER_COMB_SHARE * spacing {
                break;
            }
            for hz in [c.hz - f64::from(n) * spacing, c.hz + f64::from(n) * spacing] {
                if hz >= LOWEST_LINE_HZ {
                    places.push((hz, t));
                }
            }
        }
    }
    out
}

/// Read the FM sidebands around a carrier expected near `carrier_hint_hz` in `x`, a held span.
pub fn read_sidebands(x: &[f32], sample_rate: u32, carrier_hint_hz: f64, search: SidebandSearch) -> Result<SidebandReading, String> {
    read_sidebands_among(x, sample_rate, carrier_hint_hz, search, OtherKeys::default())
}

/// As [`read_sidebands`], for one key of a chord: the other keys' carriers and the lines about
/// them at their rate are left out, so two carriers cannot pair and no side is read off another
/// key's line. A line on the key's own carrier or comb is kept for pairing, though another key's
/// comb runs through it too.
pub fn read_sidebands_among(
    x: &[f32],
    sample_rate: u32,
    carrier_hint_hz: f64,
    search: SidebandSearch,
    others: OtherKeys<'_>,
) -> Result<SidebandReading, String> {
    let sr = f64::from(sample_rate);
    let span_s = x.len() as f64 / sr;
    if span_s < MIN_SPAN_S - 1e-9 {
        return Err(format!("the held span is {span_s:.2} s; the sideband reader needs at least {MIN_SPAN_S} s"));
    }
    if !(carrier_hint_hz.is_finite() && carrier_hint_hz > 0.0 && carrier_hint_hz < sr / 2.0) {
        return Err(format!("carrier {carrier_hint_hz} Hz is outside 0 to {} Hz", sr / 2.0));
    }
    let keep = ((MAX_SPAN_S * sr) as usize).min(x.len());
    let start = (x.len() - keep) / 2;
    let s = spectrum(&x[start..start + keep], sample_rate);
    let w = 2f64.powf(CARRIER_WINDOW_SEMITONES / 12.0);
    let (mid_lo, mid_hi) = (carrier_hint_hz / w, carrier_hint_hz * w);
    let unpadded_bin = sr / keep as f64;
    let min_hz = search.min_hz.max(MIN_SPACING_HZ).max(MIN_SPACING_BINS * unpadded_bin);
    let max_hz = search.max_hz.min(MAX_SPACING_OF_CARRIER * mid_lo);
    if !(min_hz.is_finite() && max_hz.is_finite() && min_hz < max_hz) {
        return Err(format!(
            "no spacing to search: {min_hz:.1} to {max_hz:.1} Hz (spacings stay under {MAX_SPACING_OF_CARRIER} of a carrier near \
             {carrier_hint_hz:.1} Hz, and at least {min_hz:.1} Hz over this span)"
        ));
    }
    let (lo, hi) = (s.bin((mid_lo - max_hz).max(LOWEST_LINE_HZ)), s.bin((mid_hi + max_hz).min(sr / 2.0)));
    let floor = s.median(lo, hi);
    let top = s.db[lo..hi.max(lo + 1)].iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_db = (floor + OVER_FLOOR_DB).max(top - DYNAMIC_RANGE_DB);
    let places = other_keys_places(&s, others, carrier_hint_hz, min_db, unpadded_bin);
    let theirs = |hz: f64| places.shared_or_theirs(hz);
    let (other_lines, lines): (Vec<Line>, Vec<Line>) = s.lines(lo, hi, min_db).into_iter().partition(|l| places.only_theirs(l.hz));

    let mut pairs: Vec<Pair> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        for u in &lines[i + 1..] {
            let (mid, half) = ((l.hz + u.hz) / 2.0, (u.hz - l.hz) / 2.0);
            if half > max_hz {
                break;
            }
            if half >= min_hz && (mid_lo..=mid_hi).contains(&mid) {
                pairs.push(Pair { mid, half, db: l.db.min(u.db), loud_db: l.db.max(u.db) });
            }
        }
    }
    // Every pair of an evenly spaced comb shares a midpoint with others, at the carrier and at each
    // half step of the comb, and folded or filtered lines can pair about a point where nothing
    // sounds. So the carrier is a line near the strongest in its window, and of those the one the
    // most level-symmetric pairs agree on.
    let in_window: Vec<Line> = lines.iter().copied().filter(|l| (mid_lo..=mid_hi).contains(&l.hz)).collect();
    let Some(window_top) = in_window.iter().copied().max_by(|a, b| a.db.total_cmp(&b.db)) else {
        return Err(format!(
            "no line stands over the floor within {CARRIER_WINDOW_SEMITONES} semitones of {carrier_hint_hz:.1} Hz: the key is not \
             sounding there, or it is under the input's floor"
        ));
    };
    let tol = MATCH_BINS * unpadded_bin;
    let agreeing = |hz: f64| pairs.iter().copied().filter(move |p| (p.mid - hz).abs() <= tol);
    let chosen = in_window
        .iter()
        .filter(|l| l.db >= window_top.db - CARRIER_CHOICE_DB)
        .map(|l| (*l, agreeing(l.hz).map(|p| p.symmetry()).sum::<f64>()))
        .filter(|&(_, w)| w > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1));
    let Some((carrier_line, _)) = chosen else {
        return Err(format!(
            "no sideband pairs {min_hz:.1} to {max_hz:.1} Hz apart about the carrier line near {carrier_hint_hz:.1} Hz ({:.2} Hz at \
             {:.1} dBFS): no modulation reached the carrier, or its sidebands are under the input's floor",
            window_top.hz, window_top.db
        ));
    };
    let carrier = {
        let (num, den) = agreeing(carrier_line.hz).fold((0.0, 0.0), |(n, d), p| (n + p.symmetry() * p.mid, d + p.symmetry()));
        num / den
    };
    let mut agreed: Vec<Pair> = pairs.iter().copied().filter(|p| (p.mid - carrier).abs() <= tol).collect();
    agreed.sort_by(|a, b| a.half.total_cmp(&b.half));

    let top_pair = agreed.iter().map(|p| p.db).fold(f64::NEG_INFINITY, f64::max);
    let strong: Vec<Pair> = agreed.iter().copied().filter(|p| p.db >= top_pair - WITHIN_DB).collect();
    if strong.is_empty() {
        return Err(format!("no sideband pairs agree on a carrier near {carrier_hint_hz:.1} Hz"));
    }
    let order_of = |d: f64, base: f64| -> Option<u32> {
        let r = d / base;
        let n = r.round();
        (n >= 1.0 && n <= f64::from(MAX_ORDER) && (r - n).abs() <= EXPLAIN_TOL * r).then_some(n as u32)
    };
    let explains = |i: usize| strong[i..].iter().all(|q| order_of(q.half, strong[i].half).is_some());
    let (rate_i, explained_all) = match (0..strong.len()).find(|&i| explains(i)) {
        Some(i) => (i, true),
        None => {
            let i = (0..strong.len()).max_by(|&a, &b| strong[a].db.total_cmp(&strong[b].db)).unwrap_or(0);
            (i, false)
        }
    };
    let base = strong[rate_i];
    let mut unexplained: Vec<f64> = strong[..rate_i].iter().map(|p| p.half).collect();
    if !explained_all {
        unexplained.extend(strong[rate_i + 1..].iter().filter(|q| order_of(q.half, base.half).is_none()).map(|q| q.half));
    }
    // Refine the spacing over every strong pair it explains, each divided by its order.
    let (mut num, mut den) = (0.0, 0.0);
    for q in &strong {
        if let Some(n) = order_of(q.half, base.half) {
            let w = q.amp();
            num += w * q.half / f64::from(n);
            den += w;
        }
    }
    let spacing = if den > 0.0 { num / den } else { base.half };

    let carrier_dbfs = carrier_line.db;
    let floor_db = floor - carrier_dbfs;
    let margin_db = base.db - floor;
    let pair_re_carrier = base.db - carrier_dbfs;
    let strongest = lines.iter().copied().max_by(|a, b| a.db.total_cmp(&b.db)).unwrap_or(carrier_line);
    let nyquist = sr / 2.0;
    let half = s.padded(PEAK_BINS);
    let mut sidebands = Vec::new();
    for n in 1..=MAX_ORDER {
        let read = |hz: f64| -> Option<f64> { s.peak_near(hz, half).filter(|&v| v >= floor + REPORT_OVER_FLOOR_DB).map(|v| v - carrier_dbfs) };
        let (lo_hz, up_hz) = (carrier - f64::from(n) * spacing, carrier + f64::from(n) * spacing);
        if up_hz >= nyquist {
            break;
        }
        let lower_hz = (lo_hz >= LOWEST_LINE_HZ).then_some(lo_hz);
        let blocked = lower_hz.is_some_and(theirs) || theirs(up_hz);
        let lower_db = lower_hz.filter(|&hz| !theirs(hz)).and_then(read);
        let upper_db = Some(up_hz).filter(|&hz| !theirs(hz)).and_then(read);
        if n > 1 && lower_db.is_none() && upper_db.is_none() && !blocked {
            break;
        }
        sidebands.push(SidebandOrder { order: n, lower_hz, upper_hz: up_hz, lower_db, upper_db });
    }
    let mut why = Vec::new();
    let over_floor = carrier_dbfs - floor;
    if over_floor < MIN_CARRIER_OVER_FLOOR_DB {
        why.push(format!("the carrier stands {over_floor:.1} dB over the floor, under {MIN_CARRIER_OVER_FLOOR_DB}"));
    }
    let under = strongest.db - carrier_dbfs;
    if under > MAX_CARRIER_UNDER_DB {
        why.push(format!("the carrier is {under:.1} dB under the line at {:.2} Hz, past {MAX_CARRIER_UNDER_DB}", strongest.hz));
    }
    if margin_db < MIN_MARGIN_DB {
        why.push(format!("the rate's pair stands {margin_db:.1} dB over the floor, under {MIN_MARGIN_DB}"));
    }
    if pair_re_carrier < MIN_PAIR_DB {
        why.push(format!("the rate's pair is {pair_re_carrier:.1} dB under the carrier, past {MIN_PAIR_DB}"));
    }
    if !unexplained.is_empty() {
        why.push(format!(
            "strong pairs at {} Hz are no multiple of the rate up to order {MAX_ORDER}",
            unexplained.iter().map(|h| format!("{h:.1}")).collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(SidebandReading {
        carrier_hz: carrier,
        carrier_dbfs,
        strongest_line_hz: strongest.hz,
        strongest_line_db: strongest.db - carrier_dbfs,
        other_keys_lines_hz: other_lines.iter().map(|l| l.hz).collect(),
        spacing_hz: spacing,
        sidebands,
        floor_db,
        margin_db,
        unexplained_hz: unexplained,
        pairs: agreed.len(),
        trusted: why.is_empty(),
        why_untrusted: (!why.is_empty()).then(|| why.join("; ")),
        ratio: classify(spacing, carrier),
    })
}

/// Synthetic FM for tests and fixtures: a sine carrier whose frequency follows `fc * 2^(cents(t) /
/// 1200)` (exponential, as on a synth's pitch CV) or `fc + dev(t)` (linear).
pub mod synthetic {
    use std::f64::consts::TAU;

    /// How the modulator bends the carrier.
    #[derive(Debug, Clone, Copy)]
    pub enum Bend {
        /// Peak deviation in Hz: the index is deviation over rate.
        Linear { deviation_hz: f64 },
        /// Peak deviation in cents, on a pitch CV.
        Exponential { cents: f64 },
    }

    /// `seconds` of a sine carrier at `carrier_hz`, amplitude `amp`, bent by a sine at `rate_hz`,
    /// plus any extra linear modulators (rate, deviation in Hz).
    pub fn fm(sample_rate: u32, seconds: f64, carrier_hz: f64, rate_hz: f64, bend: Bend, extra: &[(f64, f64)], amp: f64) -> Vec<f32> {
        let sr = f64::from(sample_rate);
        let n = (seconds * sr) as usize;
        let mut phase = 0.0f64;
        (0..n)
            .map(|i| {
                let t = i as f64 / sr;
                let m = (TAU * rate_hz * t).sin();
                let mut f = match bend {
                    Bend::Linear { deviation_hz } => carrier_hz + deviation_hz * m,
                    Bend::Exponential { cents } => carrier_hz * (cents * m / 1200.0).exp2(),
                };
                for &(r, d) in extra {
                    f += d * (TAU * r * t).sin();
                }
                let v = amp * phase.sin();
                phase = (phase + TAU * f / sr) % TAU;
                v as f32
            })
            .collect()
    }

    /// The Bessel function of the first kind, J_n(x), by its series (small x).
    pub fn bessel_j(n: u32, x: f64) -> f64 {
        let mut term = (x / 2.0).powi(n as i32) / (1..=n).map(f64::from).product::<f64>();
        let mut sum = term;
        for k in 1..60 {
            term *= -(x / 2.0).powi(2) / (f64::from(k) * f64::from(k + n));
            sum += term;
        }
        sum
    }

    /// I_0(x), the modified Bessel function: the mean of e^(x sin), by its series.
    pub fn bessel_i0(x: f64) -> f64 {
        let (mut term, mut sum) = (1.0, 1.0);
        for k in 1..60 {
            term *= (x / 2.0).powi(2) / f64::from(k * k);
            sum += term;
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::synthetic::{Bend, bessel_i0, bessel_j, fm};
    use super::*;
    use std::f64::consts::{LN_2, TAU};

    const SR: u32 = 48_000;

    fn wide(rate: f64) -> SidebandSearch {
        SidebandSearch { min_hz: rate / 4.0, max_hz: rate * 4.0 }
    }

    fn pct(a: f64, b: f64) -> f64 {
        100.0 * (a - b).abs() / b
    }

    /// Linear FM at index 1 off a sine: the rate, the carrier and orders 1 to 3 at the Bessel levels.
    #[test]
    fn reads_the_rate_and_the_bessel_levels_of_linear_fm() {
        let (fc, fm_hz, beta) = (2000.0, 310.0, 1.0);
        let x = fm(SR, 2.0, fc, fm_hz, Bend::Linear { deviation_hz: beta * fm_hz }, &[], 0.3);
        let r = read_sidebands(&x, SR, 1990.0, wide(fm_hz)).unwrap();
        assert!(pct(r.spacing_hz, fm_hz) < 0.05, "{r:?}");
        assert!(pct(r.carrier_hz, fc) < 0.01, "{r:?}");
        assert!(r.trusted, "{r:?}");
        for n in 1..=3u32 {
            let want = 20.0 * (bessel_j(n, beta) / bessel_j(0, beta)).abs().log10();
            let o = r.sidebands[n as usize - 1];
            for got in [o.lower_db.unwrap(), o.upper_db.unwrap()] {
                assert!((got - want).abs() < 0.5, "order {n}: {got:.2} dB, Bessel {want:.2}: {r:?}");
            }
        }
        assert_eq!(r.ratio.kind, RatioKind::Inharmonic, "{:?}", r.ratio);
    }

    /// A 1:3 ratio puts every line on the series of a third of the carrier.
    #[test]
    fn a_whole_ratio_is_harmonic_and_names_its_fundamental() {
        let x = fm(SR, 1.5, 1500.0, 500.0, Bend::Linear { deviation_hz: 400.0 }, &[], 0.3);
        let r = read_sidebands(&x, SR, 1500.0, wide(500.0)).unwrap();
        assert!(pct(r.spacing_hz, 500.0) < 0.05, "{r:?}");
        assert_eq!((r.ratio.kind, r.ratio.nearest), (RatioKind::Harmonic, Some([1, 3])), "{:?}", r.ratio);
        assert!((r.ratio.common_fundamental_hz.unwrap() - 500.0).abs() < 0.5);
        let c = classify(5.0, 1000.0);
        assert_eq!((c.kind, c.nearest), (RatioKind::SubAudio, None));
        let off = classify(1000.0 * 2f64.powf(-0.5) , 1000.0);
        assert_eq!(off.kind, RatioKind::Inharmonic, "1/sqrt 2 is no ratio of small numbers: {off:?}");
    }

    /// The spike's case: a steady 6 Hz pair 29 dB under the carrier sits on every take beside the
    /// MG1 sidebands at 425 Hz. Without the order cap 6 Hz "explains" 425 Hz (ratio 70.8, inside a
    /// tolerance of 2.1) and is returned as the rate.
    #[test]
    fn the_order_cap_keeps_a_slow_line_from_explaining_a_fast_one() {
        let six = (6.0, 0.071 * 6.0);
        let x = fm(SR, 2.0, 4186.0, 425.0, Bend::Linear { deviation_hz: 0.12 * 425.0 }, &[six], 0.3);
        let r = read_sidebands(&x, SR, 4186.0, SidebandSearch { min_hz: 3.0, max_hz: 2000.0 }).unwrap();
        assert!(pct(r.spacing_hz, 425.0) < 0.1, "the rate is the MG1 spacing, not the 6 Hz line: {r:?}");
        assert_eq!(r.unexplained_hz.len(), 1, "{r:?}");
        assert!((r.unexplained_hz[0] - 6.0).abs() < 0.3, "{r:?}");
        assert!(!r.trusted, "a strong line the rate does not explain leaves it untrusted");
    }

    /// The two rates the spike's pair search missed, 1.2 and 1.9 kHz on a 4186 Hz carrier, read
    /// with a carrier hint 15 cents off, as an untuned panel gives.
    #[test]
    fn wide_spacings_read_with_a_carrier_hint_that_is_off() {
        for rate in [1201.0, 1922.0] {
            let x = fm(SR, 2.0, 4186.0, rate, Bend::Linear { deviation_hz: 0.3 * rate }, &[], 0.3);
            let r = read_sidebands(&x, SR, 4186.0 * 2f64.powf(15.0 / 1200.0), wide(rate)).unwrap();
            assert!(pct(r.spacing_hz, rate) < 0.05, "{rate}: {r:?}");
            assert!(pct(r.carrier_hz, 4186.0) < 0.01, "{rate}: {r:?}");
            assert!(r.trusted, "{rate}: {r:?}");
        }
    }

    /// On a pitch CV the deviation is in cents: the sidebands keep the rate's spacing, and the
    /// lines centre on the carrier raised by I0(cents ln 2 / 1200), the mean of the bend.
    #[test]
    fn exponential_fm_keeps_the_spacing_and_raises_the_carrier() {
        let (fc, rate, cents) = (2093.0, 262.0, 313.0);
        let x = fm(SR, 2.0, fc, rate, Bend::Exponential { cents }, &[], 0.3);
        let r = read_sidebands(&x, SR, fc, wide(rate)).unwrap();
        assert!(pct(r.spacing_hz, rate) < 0.05, "{r:?}");
        let raised = fc * bessel_i0(cents * std::f64::consts::LN_2 / 1200.0);
        assert!((1200.0 * (r.carrier_hz / raised).log2()).abs() < 0.5, "carrier {} for {raised}: {r:?}", r.carrier_hz);
        assert!(r.sidebands[0].lower_db.unwrap() != r.sidebands[0].upper_db.unwrap(), "the sides differ under exponential FM");
    }

    /// `poles` one-pole low-passes at `cut_hz`: the tilt a nearly closed filter puts on a take.
    fn low_pass(x: &[f32], cut_hz: f64, poles: usize) -> Vec<f32> {
        let a = 1.0 - (-TAU * cut_hz / f64::from(SR)).exp();
        let mut v: Vec<f64> = x.iter().map(|&s| f64::from(s)).collect();
        for _ in 0..poles {
            let mut y = 0.0;
            for s in &mut v {
                y += a * (*s - y);
                *s = y;
            }
        }
        v.into_iter().map(|s| s as f32).collect()
    }

    fn noise(n: usize, amp: f64, seed: u64) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                (amp * ((s >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0)) as f32
            })
            .collect()
    }

    /// `x` times `gain` over the input's noise: uniform noise of amplitude 7e-4 reads about
    /// -110 dBFS a bin in a 2 s span.
    fn over_floor(x: &[f32], gain: f64, seed: u64) -> Vec<f32> {
        x.iter().zip(noise(x.len(), 7e-4, seed)).map(|(&v, n)| (f64::from(v) * gain) as f32 + n).collect()
    }

    /// The level of a sine at exactly `hz` in `x`, dBFS, through the reader's Hann window.
    fn line_dbfs(x: &[f32], hz: f64) -> f64 {
        let n = x.len() as f64;
        let (mut re, mut im, mut sw) = (0.0, 0.0, 0.0);
        for (i, &v) in x.iter().enumerate() {
            let w = 0.5 - 0.5 * (TAU * i as f64 / n).cos();
            let ph = TAU * hz * i as f64 / f64::from(SR);
            re += f64::from(v) * w * ph.cos();
            im -= f64::from(v) * w * ph.sin();
            sw += w;
        }
        20.0 * (2.0 * re.hypot(im) / sw).log10()
    }

    fn sine(hz: f64, amp: f64, phase: f64) -> impl Fn(usize) -> f64 {
        move |i| amp * (TAU * hz * i as f64 / f64::from(SR) + phase).sin()
    }

    /// LEFT's triangle as measured at 4', key 57 (2026-12-10): h2 -13.4, h3 -32.8, h4 -23.7 and
    /// h5 -30.2 dB re h1, every harmonic bent by one exponential MG1 at `rate`.
    fn triangle_fm(fc: f64, rate: f64, cents: f64, amp: f64) -> Vec<f32> {
        let shape = [0.0, -13.4, -32.8, -23.7, -30.2].map(|db: f64| amp * 10f64.powf(db / 20.0));
        let sr = f64::from(SR);
        let mut phase = 0.0f64;
        (0..2 * SR as usize)
            .map(|i| {
                let m = (TAU * rate * i as f64 / sr).sin();
                let v: f64 = shape.iter().enumerate().map(|(k, a)| a * ((k + 1) as f64 * phase).sin()).sum();
                phase = (phase + TAU * fc * (cents * m / 1200.0).exp2() / sr) % (TAU * 60.0);
                v as f32
            })
            .collect()
    }

    /// The kinds of take the reader read right on the synth, open and under a low-pass tilt: the
    /// measured triangle at the indices of the 2026-12-10 takes, 0.5 and 0.99 at a 1/2 ratio and
    /// 1.01 at an inharmonic one (here 62.43 Hz, one of the rates MG1 ran at). At 1/2 its h2 comb
    /// falls on h1's lines; the carrier is h1's, raised by I0 of the bend.
    #[test]
    fn reads_the_measured_triangle_open_and_tilted() {
        let fc: f64 = 228.61;
        for (rate, index) in [(fc / 2.0, 0.5f64), (fc / 2.0, 0.99), (62.43, 1.01)] {
            let cents = 1200.0 * (index * rate / fc).asinh() / LN_2;
            let raised = fc * bessel_i0(cents * LN_2 / 1200.0);
            for tilt in [None, Some((120.0, 4))] {
                let x = triangle_fm(fc, rate, cents, 0.01);
                let x = tilt.map_or(x.clone(), |(cut, poles)| low_pass(&x, cut, poles));
                let r = read_sidebands(&over_floor(&x, 1.0, 3), SR, fc, wide(rate)).unwrap();
                assert!((1200.0 * (r.carrier_hz / raised).log2()).abs() < 0.5, "{rate} {index} {tilt:?}: {r:?}");
                assert!(pct(r.spacing_hz, rate) < 0.05, "{rate} {index} {tilt:?}: {r:?}");
                assert!(r.trusted, "{rate} {index} {tilt:?}: {r:?}");
            }
        }
    }

    /// The take with the filter nearly closed (2026-12-10): a carrier at 228.61 Hz and -40.5 dBFS
    /// under a low-pass tilt, its lower sidebands past order 3 folded through 0 Hz. Folded and
    /// upper lines pair about 217.42 Hz, seven half spacings of 62.12 Hz, where nothing sounds;
    /// the reader once took that midpoint for the carrier and trusted it.
    #[test]
    fn a_folded_pair_under_a_low_pass_does_not_take_the_carrier() {
        let (fc, rate) = (228.61, 62.12);
        let x = low_pass(&fm(SR, 2.0, fc, rate, Bend::Linear { deviation_hz: 2.0 * rate }, &[], 0.3), 120.0, 4);
        let x = over_floor(&x, 10f64.powf((-40.5 - line_dbfs(&x, fc)) / 20.0), 11);
        let r = read_sidebands(&x, SR, 228.0, wide(rate)).unwrap();
        assert!((r.carrier_hz - fc).abs() < 0.05, "the carrier is the line at {fc} Hz: {r:?}");
        assert!((r.carrier_dbfs + 40.5).abs() < 0.5, "{r:?}");
        assert!(pct(r.spacing_hz, rate) < 0.05, "{r:?}");
        assert!(r.trusted, "{r:?}");
    }

    /// A depth-0 take: the key sounds at 228.61 Hz with no sidebands, over mains hum at 50 Hz and
    /// its harmonics 40 dB under it. Hum lines pair about 225 Hz, where nothing sounds; the reader
    /// once read FM at 25 Hz on that midpoint, its carrier under the floor, and trusted it.
    #[test]
    fn a_take_with_no_sidebands_is_not_read_as_fm() {
        let key = sine(228.61, 0.01, 0.0);
        let hum: Vec<_> = (1..=10).map(|k| sine(50.0 * f64::from(k), 1e-4, f64::from(k))).collect();
        let x: Vec<f32> = (0..2 * SR as usize).map(|i| (key(i) + hum.iter().map(|h| h(i)).sum::<f64>()) as f32).collect();
        match read_sidebands(&over_floor(&x, 1.0, 5), SR, 228.0, wide(62.43)) {
            Err(e) => assert!(e.contains("no sideband pairs"), "{e}"),
            Ok(r) => assert!(!r.trusted && (r.carrier_hz - 228.61).abs() < 0.05, "a take with no sidebands read as FM: {r:?}"),
        }
    }

    /// FM at index 1 whose carrier stands only 15 dB over the input's floor: its first sidebands
    /// clear the old 10 dB margin, but a line that weak is not trusted as the carrier.
    #[test]
    fn a_carrier_near_the_floor_is_not_trusted() {
        let (fc, rate) = (228.61, 62.43);
        let x = fm(SR, 2.0, fc, rate, Bend::Linear { deviation_hz: rate }, &[], 0.3);
        let quiet = over_floor(&x, 10f64.powf((-95.0 - line_dbfs(&x, fc)) / 20.0), 19);
        let r = read_sidebands(&quiet, SR, fc, wide(rate));
        assert!(!matches!(&r, Ok(r) if r.trusted), "{r:?}");
        if let Ok(r) = r {
            assert!(r.why_untrusted.as_deref().is_some_and(|w| w.contains("the carrier stands")), "{r:?}");
        }
    }

    /// A key read beside another key 35 dB louder that the call did not name: the quiet carrier is
    /// read, but not trusted, since a line that far under its neighbour may be the neighbour's.
    #[test]
    fn a_carrier_far_under_another_line_is_not_trusted() {
        let (fc, rate) = (228.61, 62.43);
        let key = fm(SR, 2.0, fc, rate, Bend::Linear { deviation_hz: 0.5 * rate }, &[], 0.001);
        let loud = sine(298.32, 0.001 * 10f64.powf(35.0 / 20.0), 0.0);
        let x: Vec<f32> = key.iter().enumerate().map(|(i, &v)| v + loud(i) as f32).collect();
        let r = read_sidebands(&over_floor(&x, 1.0, 29), SR, fc, wide(rate)).unwrap();
        assert!((r.carrier_hz - fc).abs() < 0.05, "{r:?}");
        assert!((r.strongest_line_hz - 298.32).abs() < 0.05, "{r:?}");
        assert!(!r.trusted && r.why_untrusted.as_deref().is_some_and(|w| w.contains("under the line at 298.32")), "{r:?}");
    }

    /// A chord on the synth: carriers sounding at 222.52 and 298.32 Hz under one MG1 at 108.66 Hz,
    /// each expected 58.7 cents flat of where it sounds (the mean pitch rose that much at implied
    /// index 0.46). The carriers pair about 260.4 Hz, inside the upper key's window; the reader
    /// once read that midpoint as the upper key's carrier.
    #[test]
    fn a_chords_carriers_do_not_pair() {
        let rate: f64 = 108.66;
        let cents = 1200.0 * (0.46 * rate / 222.52).asinh() / LN_2;
        let rise = bessel_i0(cents * LN_2 / 1200.0);
        let sounding = [222.52, 298.32];
        let (a, b) = (fm(SR, 2.0, sounding[0] / rise, rate, Bend::Exponential { cents }, &[], 0.01), fm(SR, 2.0, sounding[1] / rise, rate, Bend::Exponential { cents }, &[], 0.01));
        let x: Vec<f32> = a.iter().zip(&b).map(|(p, q)| p + q).collect();
        let x = over_floor(&x, 1.0, 13);
        let hints = sounding.map(|f| f * 2f64.powf(-58.7 / 1200.0));
        for i in 0..2 {
            let others = [hints[1 - i]];
            let r = read_sidebands_among(&x, SR, hints[i], wide(rate), OtherKeys { carriers_hz: &others, rate_hz: rate }).unwrap();
            assert!((r.carrier_hz - sounding[i]).abs() < 0.1, "key {i} sounds at {}: {r:?}", sounding[i]);
            assert!(pct(r.spacing_hz, rate) < 0.1, "key {i}: {r:?}");
            assert!(r.trusted, "key {i}: {r:?}");
        }
    }

    /// Two keys a semitone apart, each expected 58.7 cents flat of where it sounds as in the chord
    /// above, and either one 6 dB louder: the louder carrier stands in the quieter key's window and
    /// its pairs outweigh the quieter key's own. The lower key sounds nearer the upper key's expected
    /// pitch than its own, so the keys are found together, by one ratio from expected to sounding.
    #[test]
    fn a_louder_neighbour_in_the_window_is_left_out() {
        let rate = 108.66;
        let sounding = [222.52, 222.52 * 2f64.powf(1.0 / 12.0)];
        let hints = sounding.map(|f| f * 2f64.powf(-58.7 / 1200.0));
        for amps in [[0.01, 0.02], [0.02, 0.01]] {
            let key = |i: usize| fm(SR, 2.0, sounding[i], rate, Bend::Linear { deviation_hz: 0.5 * rate }, &[], amps[i]);
            let x: Vec<f32> = key(0).iter().zip(&key(1)).map(|(p, q)| p + q).collect();
            let x = over_floor(&x, 1.0, 23);
            for i in 0..2 {
                let others = [hints[1 - i]];
                let r = read_sidebands_among(&x, SR, hints[i], wide(rate), OtherKeys { carriers_hz: &others, rate_hz: rate }).unwrap();
                assert!((r.carrier_hz - sounding[i]).abs() < 0.1, "amps {amps:?}, key {i} sounds at {}: {r:?}", sounding[i]);
                assert!(pct(r.spacing_hz, rate) < 0.1, "amps {amps:?}, key {i}: {r:?}");
                assert!(r.trusted, "amps {amps:?}, key {i}: {r:?}");
            }
        }
    }

    /// Consonant chords at a harmonic rate: each key's comb runs through the other key's lines, so
    /// the key's own carrier and sidebands sit on the other key's comb. Each key expected 58.7 cents
    /// flat of where it sounds, as on the synth, open and under the low-pass tilt of a nearly closed
    /// filter. The reader once left out every line on another key's comb, its own carrier with
    /// them: at 260 and 390 Hz by 130 the lower key read a trusted carrier at 258.29 Hz and the
    /// upper key found no pairs. At whole ratios each key reads its own carrier; at C4 and G4 equal
    /// tempered by 130.8 the combs sit 0.43 Hz apart, under a 2 s span's resolution, and the chord
    /// reading is the one the key gives read alone, refusal included.
    #[test]
    fn a_chord_at_a_harmonic_rate_keeps_each_keys_own_lines() {
        let whole = [([260.0, 390.0], 130.0), ([220.0, 440.0], 110.0), ([220.0, 330.0], 55.0)];
        let tempered = [([261.63, 392.0], 130.8)];
        for (exact, (sounding, rate)) in whole.into_iter().map(|c| (true, c)).chain(tempered.into_iter().map(|c| (false, c))) {
            let hints = sounding.map(|f: f64| f * 2f64.powf(-58.7 / 1200.0));
            for (index, tilt) in [(0.5, None), (1.0, None), (0.5, Some((300.0, 2)))] {
                let key = |i: usize| fm(SR, 2.0, sounding[i], rate, Bend::Linear { deviation_hz: index * rate }, &[], 0.01);
                let x: Vec<f32> = key(0).iter().zip(&key(1)).map(|(p, q)| p + q).collect();
                let x = tilt.map_or(x.clone(), |(cut, poles)| low_pass(&x, cut, poles));
                let x = over_floor(&x, 1.0, 31);
                for i in 0..2 {
                    let case = format!("{sounding:?} by {rate}, index {index}, {tilt:?}, key {i}");
                    let others = [hints[1 - i]];
                    let r = read_sidebands_among(&x, SR, hints[i], wide(rate), OtherKeys { carriers_hz: &others, rate_hz: rate });
                    if exact {
                        let r = r.unwrap_or_else(|e| panic!("{case}: {e}"));
                        assert!((r.carrier_hz - sounding[i]).abs() < 0.1, "{case}: {r:?}");
                        assert!(pct(r.spacing_hz, rate) < 0.1, "{case}: {r:?}");
                        assert!(r.trusted, "{case}: {r:?}");
                    } else {
                        let alone = read_sidebands(&x, SR, hints[i], wide(rate));
                        let read = |r: &Result<SidebandReading, String>| r.as_ref().ok().map(|r| ((r.carrier_hz * 10.0).round(), r.trusted));
                        assert_eq!(read(&r), read(&alone), "{case}: chord {r:?}, alone {alone:?}");
                    }
                }
            }
        }
    }

    /// A line 1.3 Hz from the upper order-2 sideband and 10 dB under the carrier. The reader once
    /// took the strongest bin within 1.25 bins of the sideband, which was the near line's lobe.
    #[test]
    fn a_near_line_does_not_stand_in_for_a_sideband() {
        let (fc, rate) = (228.61, 62.43);
        let x = over_floor(&fm(SR, 2.0, fc, rate, Bend::Linear { deviation_hz: 0.5 * rate }, &[], 0.01), 1.0, 17);
        let clean = read_sidebands(&x, SR, fc, wide(rate)).unwrap();
        let line = sine(clean.sidebands[1].upper_hz + 1.3, 10f64.powf((clean.carrier_dbfs - 10.0) / 20.0), 0.3);
        let near: Vec<f32> = x.iter().enumerate().map(|(i, &v)| v + line(i) as f32).collect();
        let r = read_sidebands(&near, SR, fc, wide(rate)).unwrap();
        let (want, got) = (clean.sidebands[1].upper_db.unwrap(), r.sidebands[1].upper_db);
        assert!(got.is_some_and(|g| (g - want).abs() < 1.0), "order 2 upper {got:?} dB, {want:.2} without the near line: {r:?}");
        let bessel = 20.0 * (bessel_j(2, 0.5) / bessel_j(0, 0.5)).log10();
        assert!((want - bessel).abs() < 0.5, "the clean reading is the Bessel level {bessel:.2}: {clean:?}");
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let x = fm(SR, 0.5, 1000.0, 100.0, Bend::Linear { deviation_hz: 50.0 }, &[], 0.3);
        assert!(read_sidebands(&x, SR, 1000.0, wide(100.0)).unwrap_err().contains("at least 1"));
        let x = fm(SR, 1.5, 1000.0, 100.0, Bend::Linear { deviation_hz: 0.0 }, &[], 0.3);
        assert!(read_sidebands(&x, SR, 1000.0, wide(100.0)).unwrap_err().contains("no sideband pairs"));
        // A plain sine's own side lobes are lines too; none may read as a pair.
        let err = read_sidebands(&x, SR, 1000.0, SidebandSearch { min_hz: 0.5, max_hz: 500.0 }).unwrap_err();
        assert!(err.contains("no sideband pairs"), "{err}");
        assert!(read_sidebands(&x, SR, 1000.0, SidebandSearch { min_hz: 900.0, max_hz: 1200.0 }).unwrap_err().contains("no spacing"));
    }
}
