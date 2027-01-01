//! A scrolling spectrogram of one hub input, for the GUI's Listening Glass.
//!
//! The newest column sits at the right. Each column is one analysis frame that ends at a whole
//! multiple of the hop, counted in absolute sample indexes, so a column depends only on the
//! samples and not on when it was computed: feeding the same audio in one block or in many gives
//! the same picture.
//!
//! `update` reads the ring the way any other reader does (`HubInput::read_into`, atomics only),
//! from the thread that calls it. The GUI calls it from its own thread; the audio callback never
//! waits for it. A column whose samples the callback overwrote while it was read comes out black
//! and is counted, rather than drawn from a mix of old and new audio.
//!
//! Colour is the level in dBFS on a fixed scale, the take spectrograms' colour map (`render`)
//! from `floor_dbfs` (black) to 0 dBFS (white), so silence stays black and a quiet take looks
//! quiet.

use std::collections::VecDeque;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::hub::HubInput;
use crate::render::{self, RowRead};
use crate::ring::Lost;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveOptions {
    /// Columns across the picture.
    pub columns: u32,
    /// Rows up the picture, log frequency.
    pub rows: u32,
    /// Seconds the picture spans, oldest column to newest.
    pub seconds: f32,
    /// Bottom row, Hz.
    pub f_min_hz: f32,
    /// Top row, Hz. Held at half the sample rate.
    pub f_max_hz: f32,
    /// Black at and below this level, dBFS. White is 0 dBFS.
    pub floor_dbfs: f32,
}

impl Default for LiveOptions {
    /// 6 s by 360 columns, 50 Hz (the take spectrograms' floor) to 12 kHz, which holds
    /// RESONATOR 3 at full travel (10^(1.820 + 2.175) = 9.9 kHz, curves.rs). The floor is
    /// -90 dBFS, 20 dB under the -70 dBFS a take must reach (`PREFLIGHT_MIN_DBFS`), so the upper
    /// harmonics of a quiet take still show.
    fn default() -> Self {
        Self { columns: 360, rows: 240, seconds: 6.0, f_min_hz: 50.0, f_max_hz: 12_000.0, floor_dbfs: -90.0 }
    }
}

pub struct LiveSpectrogram {
    opts: LiveOptions,
    sample_rate: u32,
    f_min: f32,
    f_max: f32,
    /// Samples between columns.
    hop: u64,
    frame: usize,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// dB to add to a bin's power to read a sine's peak in dBFS.
    to_dbfs: f32,
    reads: Vec<RowRead>,
    /// One level per row (0 black to 1 white, row 0 at the top), oldest column first.
    columns: VecDeque<Vec<f32>>,
    /// Column number `k` of the next column to compute; its frame ends at sample `k * hop`.
    next: u64,
    lost: u64,
    samples: Vec<f32>,
    buf: Vec<Complex<f32>>,
}

impl LiveSpectrogram {
    pub fn new(sample_rate: u32, opts: LiveOptions) -> Self {
        let sr = sample_rate.max(1) as f32;
        let columns = opts.columns.max(2);
        let rows = opts.rows.max(2);
        let f_max = opts.f_max_hz.min(sr / 2.0).max(2.0);
        let f_min = opts.f_min_hz.clamp(1.0, f_max / 2.0);
        let frame = render::frame_len(sr);
        // Zero-padded twice: half the take pictures' padding, as the live one runs every frame.
        let n_fft = frame * 2;
        let window = render::hann(frame);
        let window_sum: f32 = window.iter().sum();
        let hop = ((opts.seconds.max(0.1) * sr / columns as f32).round() as u64).max(1);
        let opts = LiveOptions { columns, rows, f_min_hz: f_min, f_max_hz: f_max, ..opts };
        Self {
            opts,
            sample_rate: sample_rate.max(1),
            f_min,
            f_max,
            hop,
            frame,
            fft: FftPlanner::<f32>::new().plan_fft_forward(n_fft),
            window,
            // A sine of amplitude A peaks at A * sum(window) / 2 in its bin.
            to_dbfs: 20.0 * (2.0 / window_sum).log10(),
            reads: render::row_reads(f_min, f_max, rows, sr, n_fft),
            columns: (0..columns).map(|_| vec![0.0; rows as usize]).collect(),
            next: 0,
            lost: 0,
            samples: Vec::with_capacity(frame),
            buf: vec![Complex::new(0.0, 0.0); n_fft],
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn options(&self) -> LiveOptions {
        self.opts
    }

    /// Seconds from the oldest column to the newest.
    pub fn seconds(&self) -> f32 {
        (self.opts.columns as u64 * self.hop) as f32 / self.sample_rate as f32
    }

    /// Columns that came out black because the ring had already overwritten their samples.
    pub fn lost_columns(&self) -> u64 {
        self.lost
    }

    /// Where the newest column's frame ends, as an absolute sample index. 0 before any audio.
    pub fn newest_sample(&self) -> u64 {
        self.next.saturating_sub(1) * self.hop
    }

    /// Add the columns whose frames `input` has completed since the last update. Returns how many
    /// were computed; columns that would scroll straight out are skipped.
    pub fn update(&mut self, input: &HubInput) -> usize {
        self.update_with(input.written(), |from, to, out| input.read_into(from, to, out))
    }

    /// `update` over any reader: `written` samples so far, `read` copies a range by absolute index.
    pub fn update_with(&mut self, written: u64, mut read: impl FnMut(u64, u64, &mut Vec<f32>) -> Result<(), Lost>) -> usize {
        let newest = written / self.hop;
        if newest < self.next {
            return 0;
        }
        let shown = u64::from(self.opts.columns);
        let first = self.next.max((newest + 1).saturating_sub(shown));
        for _ in 0..(first - self.next).min(shown) {
            self.push(vec![0.0; self.opts.rows as usize]);
        }
        for k in first..=newest {
            let column = self.column(k, &mut read);
            self.push(column);
        }
        self.next = newest + 1;
        (newest + 1 - first) as usize
    }

    fn push(&mut self, column: Vec<f32>) {
        self.columns.push_back(column);
        while self.columns.len() > self.opts.columns as usize {
            self.columns.pop_front();
        }
    }

    /// Column `k`: the frame ending at sample `k * hop`, zeros before sample 0.
    fn column(&mut self, k: u64, read: &mut impl FnMut(u64, u64, &mut Vec<f32>) -> Result<(), Lost>) -> Vec<f32> {
        let end = k * self.hop;
        let start = end.saturating_sub(self.frame as u64);
        let pad = self.frame - (end - start) as usize;
        self.samples.clear();
        self.samples.resize(pad, 0.0);
        if read(start, end, &mut self.samples).is_err() || self.samples.len() != self.frame {
            self.lost += 1;
            return vec![0.0; self.opts.rows as usize];
        }
        for (i, slot) in self.buf.iter_mut().enumerate() {
            let v = if i < self.frame { self.samples[i] * self.window[i] } else { 0.0 };
            *slot = Complex::new(v, 0.0);
        }
        self.fft.process(&mut self.buf);
        let floor = self.opts.floor_dbfs.min(-1.0);
        self.reads
            .iter()
            .map(|r| {
                let dbfs = 10.0 * r.power(&self.buf).max(1e-20).log10() + self.to_dbfs;
                ((dbfs - floor) / -floor).clamp(0.0, 1.0)
            })
            .collect()
    }

    /// The level of a pixel, 0 to 1; column 0 is the oldest, row 0 the top.
    pub fn level(&self, column: u32, row: u32) -> f32 {
        self.columns[column as usize][row as usize]
    }

    /// The level of a pixel as dBFS, `floor_dbfs` for anything at or under the floor.
    pub fn dbfs(&self, column: u32, row: u32) -> f32 {
        let floor = self.opts.floor_dbfs.min(-1.0);
        floor - floor * self.level(column, row)
    }

    /// The picture as RGB bytes, rows from the top.
    pub fn rgb(&self) -> Vec<u8> {
        let (w, h) = (self.opts.columns as usize, self.opts.rows as usize);
        let mut out = Vec::with_capacity(w * h * 3);
        for r in 0..h {
            for c in &self.columns {
                out.extend_from_slice(&render::colour(c[r]));
            }
        }
        out
    }

    /// Row whose band holds `hz`, or None outside the picture.
    pub fn row_of(&self, hz: f32) -> Option<u32> {
        render::row_of(hz, self.f_min, self.f_max, self.opts.rows)
    }

    /// Height of `hz` from the top, 0 to 1, or None outside the picture. For drawing lines over it.
    pub fn y_of(&self, hz: f32) -> Option<f32> {
        y_of_hz(hz, self.f_min, self.f_max)
    }
}

/// Height of `hz` from the top of a picture spanning `f_min` to `f_max`, 0 to 1, or None outside.
/// For drawing axes before any input exists.
pub fn y_of_hz(hz: f32, f_min: f32, f_max: f32) -> Option<f32> {
    (hz.is_finite() && hz >= f_min && hz <= f_max).then(|| (f_max / hz).ln() / (f_max / f_min).ln())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    const SR: u32 = 48_000;

    fn tone(hz: f32, amp: f32, from: usize, n: usize) -> Vec<f32> {
        (from..from + n).map(|i| amp * (2.0 * PI * hz * i as f32 / SR as f32).sin()).collect()
    }

    fn loudest_row(s: &LiveSpectrogram, c: u32) -> u32 {
        (0..s.options().rows).max_by(|&a, &b| s.level(c, a).total_cmp(&s.level(c, b))).unwrap()
    }

    #[test]
    fn a_tone_lands_on_its_row_at_its_level_in_dbfs() {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        let mut s = LiveSpectrogram::new(SR, LiveOptions::default());
        // 1 kHz at -20 dBFS (amplitude 0.1) for 3 s.
        w.push(&tone(1000.0, 0.1, 0, 3 * SR as usize));
        assert!(s.update(&input) > 0);
        let last = s.options().columns - 1;
        let row = loudest_row(&s, last);
        assert!(row.abs_diff(s.row_of(1000.0).unwrap()) <= 1, "row {row}");
        let db = s.dbfs(last, row);
        assert!((db - -20.0).abs() < 1.5, "{db} dBFS");
        assert!(s.dbfs(last, s.row_of(4000.0).unwrap()) < -80.0, "nothing at 4 kHz");
        assert_eq!(s.lost_columns(), 0);
        assert!((s.seconds() - 6.0).abs() < 0.01);
        assert_eq!(s.newest_sample(), 3 * u64::from(SR), "the newest column ends at the newest sample");
    }

    /// The picture depends on the samples only: audio fed in small blocks, read after each one,
    /// gives the bytes that one read after all of it gives.
    #[test]
    fn small_updates_and_one_large_one_give_the_same_picture() {
        let x: Vec<f32> = tone(300.0, 0.3, 0, SR as usize).into_iter().chain(tone(2400.0, 0.3, SR as usize, 2 * SR as usize)).collect();
        let (a_in, mut a_w) = HubInput::synthetic("a", 0, SR);
        let (b_in, mut b_w) = HubInput::synthetic("b", 0, SR);
        let mut a = LiveSpectrogram::new(SR, LiveOptions::default());
        let mut b = LiveSpectrogram::new(SR, LiveOptions::default());
        let mut added = 0;
        for chunk in x.chunks(512) {
            a_w.push(chunk);
            added += a.update(&a_in);
        }
        b_w.push(&x);
        b.update(&b_in);
        assert_eq!(added as u64, x.len() as u64 / 800 + 1, "one column per hop, each once");
        assert!(a.rgb() == b.rgb());
        // The tone change scrolls: 2400 Hz (1 to 3 s) at the right, 300 Hz (0 to 1 s) 2.5 s back.
        let right = a.options().columns - 1;
        let hop_s = 800.0 / SR as f32;
        let back = right - (2.5 / hop_s) as u32;
        assert!(loudest_row(&a, right).abs_diff(a.row_of(2400.0).unwrap()) <= 1);
        assert!(loudest_row(&a, back).abs_diff(a.row_of(300.0).unwrap()) <= 1);
    }

    /// A column whose samples were overwritten before they were read is black and counted, not
    /// drawn from whatever the read returned.
    #[test]
    fn a_column_whose_samples_are_lost_is_black() {
        let mut s = LiveSpectrogram::new(SR, LiveOptions::default());
        let x = tone(1000.0, 0.5, 0, 2 * SR as usize);
        let lost_from = SR as u64;
        let added = s.update_with(x.len() as u64, |from, to, out| {
            out.extend_from_slice(&x[from as usize..to as usize]);
            if to > lost_from { Err(Lost { oldest: to }) } else { Ok(()) }
        });
        assert!(added > 0);
        let right = s.options().columns - 1;
        assert!((0..s.options().rows).all(|r| s.level(right, r) == 0.0), "the lost column is black");
        let before = right - (1.2 * SR as f32 / 800.0) as u32;
        assert!(s.level(before, s.row_of(1000.0).unwrap()) > 0.5, "earlier columns read fine");
        assert!(s.lost_columns() > 0);
    }

    #[test]
    fn silence_and_no_audio_stay_black() {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        let mut s = LiveSpectrogram::new(SR, LiveOptions::default());
        assert_eq!(s.update(&input), 1, "column 0 ends at sample 0");
        w.push(&vec![0.0; SR as usize]);
        s.update(&input);
        assert!(s.rgb().iter().all(|&b| b == 0));
        assert!(s.y_of(20.0).is_none() && s.y_of(20_000.0).is_none());
        assert!((s.y_of(12_000.0).unwrap()).abs() < 1e-6 && (s.y_of(50.0).unwrap() - 1.0).abs() < 1e-6);
    }
}
