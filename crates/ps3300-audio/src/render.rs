//! Spectrogram pictures of a take or a span of one, for tool results.
//!
//! Frequency runs up the image on a log scale, time runs left to right, and colour is the level
//! in dB under the loudest point of the picture. Lines can be drawn over it (f0, F1, F2 as time
//! series) and resonator bands marked as dashed rows. The output depends only on the samples and
//! the options: no clock, no randomness, so the same take gives the same PNG bytes.

use std::f32::consts::PI;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

/// Smallest and largest picture.
pub const MIN_SIZE: (u32, u32) = (64, 64);
pub const MAX_SIZE: (u32, u32) = (2048, 1024);
/// A picture whose loudest bin is under this power, dB, is silence.
const SILENT_DB: f32 = -150.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectrogramOptions {
    pub width: u32,
    pub height: u32,
    /// Bottom of the picture, Hz.
    pub f_min_hz: f32,
    /// Top of the picture, Hz. Clamped to half the sample rate.
    pub f_max_hz: f32,
    /// Levels more than this many dB under the loudest point are black.
    pub range_db: f32,
}

impl Default for SpectrogramOptions {
    fn default() -> Self {
        Self { width: 640, height: 256, f_min_hz: 50.0, f_max_hz: 8000.0, range_db: 70.0 }
    }
}

/// A line drawn over the picture: one frequency per time point, None where it has no value.
#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    pub label: String,
    pub color: [u8; 3],
    /// (seconds into the span, Hz) in time order.
    pub points: Vec<(f32, Option<f32>)>,
}

/// A dashed row across the picture at one frequency, such as a resonator band.
#[derive(Debug, Clone, PartialEq)]
pub struct BandMarker {
    pub label: String,
    pub hz: f32,
    pub color: [u8; 3],
}

/// Colours for the usual overlays.
pub const F0_COLOR: [u8; 3] = [255, 255, 255];
pub const F1_COLOR: [u8; 3] = [0, 230, 255];
pub const F2_COLOR: [u8; 3] = [120, 255, 120];
pub const F3_COLOR: [u8; 3] = [255, 120, 220];
pub const BAND_COLOR: [u8; 3] = [255, 60, 60];

/// A rendered picture, RGB, rows from the top.
#[derive(Debug, Clone, PartialEq)]
pub struct Spectrogram {
    pub width: u32,
    pub height: u32,
    pub f_min_hz: f32,
    pub f_max_hz: f32,
    pub duration_s: f32,
    /// Level of each pixel before colouring, 0 (range_db under the loudest point or less) to 1.
    levels: Vec<f32>,
    rgb: Vec<u8>,
}

/// Colour stops from quiet to loud.
const STOPS: [[f32; 3]; 5] = [[0.0, 0.0, 0.0], [40.0, 0.0, 90.0], [170.0, 30.0, 110.0], [250.0, 130.0, 30.0], [255.0, 240.0, 180.0]];

/// The colour of a level from 0 (quiet) to 1 (loud). The live spectrogram uses the same scale.
pub fn colour(v: f32) -> [u8; 3] {
    let v = v.clamp(0.0, 1.0) * (STOPS.len() - 1) as f32;
    let i = (v.floor() as usize).min(STOPS.len() - 2);
    let t = v - i as f32;
    let (a, b) = (STOPS[i], STOPS[i + 1]);
    [0, 1, 2].map(|k| (a[k] + (b[k] - a[k]) * t).round() as u8)
}

impl Spectrogram {
    /// Row whose band holds `hz`, or None outside the picture.
    pub fn row_of(&self, hz: f32) -> Option<u32> {
        row_of(hz, self.f_min_hz, self.f_max_hz, self.height)
    }

    /// Column that holds `t_s` seconds, or None outside the span.
    pub fn column_of(&self, t_s: f32) -> Option<u32> {
        if !(0.0..self.duration_s).contains(&t_s) {
            return None;
        }
        Some(((t_s / self.duration_s * self.width as f32) as u32).min(self.width - 1))
    }

    /// Level of a pixel before colouring, 0 to 1.
    pub fn level(&self, x: u32, y: u32) -> f32 {
        self.levels[(y * self.width + x) as usize]
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let i = 3 * (y * self.width + x) as usize;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    fn put(&mut self, x: i64, y: i64, c: [u8; 3]) {
        if x < 0 || y < 0 || x >= i64::from(self.width) || y >= i64::from(self.height) {
            return;
        }
        let i = 3 * (y as usize * self.width as usize + x as usize);
        self.rgb[i..i + 3].copy_from_slice(&c);
    }

    /// Draw a line over the picture, two pixels thick, joining points in neighbouring columns.
    pub fn draw_overlay(&mut self, o: &Overlay) {
        let mut last: Option<(i64, i64)> = None;
        for &(t, hz) in &o.points {
            let at = self.column_of(t).zip(hz.and_then(|h| self.row_of(h)));
            let Some((x, y)) = at.map(|(x, y)| (i64::from(x), i64::from(y))) else {
                last = None;
                continue;
            };
            match last {
                Some((lx, ly)) if (x - lx).abs() <= 1 => {
                    let (a, b) = (ly.min(y), ly.max(y));
                    for yy in a..=b {
                        self.put(x, yy, o.color);
                        self.put(x, yy + 1, o.color);
                    }
                }
                _ => {
                    self.put(x, y, o.color);
                    self.put(x, y + 1, o.color);
                }
            }
            last = Some((x, y));
        }
    }

    /// Mark a band as a dashed row: 6 pixels on, 4 off.
    pub fn draw_band(&mut self, b: &BandMarker) {
        let Some(y) = self.row_of(b.hz) else { return };
        for x in 0..self.width {
            if x % 10 < 6 {
                self.put(i64::from(x), i64::from(y), b.color);
            }
        }
    }

    /// The picture as PNG bytes (8-bit RGB).
    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, self.width, self.height);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().map_err(|e| format!("png header: {e}"))?;
            w.write_image_data(&self.rgb).map_err(|e| format!("png data: {e}"))?;
            w.finish().map_err(|e| format!("png finish: {e}"))?;
        }
        Ok(out)
    }
}

pub(crate) fn row_of(hz: f32, f_min: f32, f_max: f32, height: u32) -> Option<u32> {
    if !(hz.is_finite() && hz >= f_min && hz <= f_max) {
        return None;
    }
    let r = (f_max / hz).ln() / (f_max / f_min).ln() * height as f32;
    Some((r as u32).min(height - 1))
}

/// Edge between rows `r - 1` and `r`, Hz; row 0 is the top.
fn row_edge_hz(r: u32, f_min: f32, f_max: f32, height: u32) -> f32 {
    f_max * (f_min / f_max).powf(r as f32 / height as f32)
}

/// Analysis frame for `sample_rate`: about 46 ms rounded up to a power of two, short enough
/// for note onsets.
pub(crate) fn frame_len(sample_rate: f32) -> usize {
    ((0.046 * sample_rate) as usize).next_power_of_two().clamp(256, 16384)
}

/// Hann window of `frame` samples.
pub(crate) fn hann(frame: usize) -> Vec<f32> {
    (0..frame).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (frame - 1) as f32).cos()).collect()
}

/// How one picture row reads an FFT: the loudest bin inside its band, or the power
/// interpolated at its centre when the band holds no bin.
#[derive(Debug, Clone, Copy)]
pub(crate) enum RowRead {
    Bins(usize, usize),
    Between(usize, f32),
}

impl RowRead {
    /// The row's power from an FFT of `n_fft` points.
    pub(crate) fn power(self, buf: &[Complex<f32>]) -> f32 {
        match self {
            RowRead::Bins(a, b) => (a..=b).map(|k| buf[k].norm_sqr()).fold(0.0f32, f32::max),
            RowRead::Between(k, t) => buf[k].norm_sqr() * (1.0 - t) + buf[k + 1].norm_sqr() * t,
        }
    }
}

/// The read of each of `height` rows from `f_max` (row 0) down to `f_min`, for an FFT of
/// `n_fft` points at `sample_rate`.
pub(crate) fn row_reads(f_min: f32, f_max: f32, height: u32, sample_rate: f32, n_fft: usize) -> Vec<RowRead> {
    let bin_hz = sample_rate / n_fft as f32;
    (0..height)
        .map(|r| {
            let (hi, lo) = (row_edge_hz(r, f_min, f_max, height), row_edge_hz(r + 1, f_min, f_max, height));
            let a = (lo / bin_hz).ceil() as usize;
            let b = ((hi / bin_hz).floor() as usize).min(n_fft / 2);
            if b >= a {
                RowRead::Bins(a, b)
            } else {
                let c = (lo * hi).sqrt() / bin_hz;
                RowRead::Between((c.floor() as usize).min(n_fft / 2 - 1), c.fract())
            }
        })
        .collect()
}

/// Render `x` (mono, `sample_rate`) as a spectrogram, then draw `overlays` and `bands` on it.
/// Sizes are clamped to `MIN_SIZE` and `MAX_SIZE`.
pub fn render(x: &[f32], sample_rate: u32, opts: &SpectrogramOptions, overlays: &[Overlay], bands: &[BandMarker]) -> Spectrogram {
    let width = opts.width.clamp(MIN_SIZE.0, MAX_SIZE.0);
    let height = opts.height.clamp(MIN_SIZE.1, MAX_SIZE.1);
    let sr = sample_rate.max(1) as f32;
    let f_max = opts.f_max_hz.min(sr / 2.0).max(2.0);
    let f_min = opts.f_min_hz.clamp(1.0, f_max / 2.0);
    let range_db = opts.range_db.clamp(10.0, 160.0);
    let duration_s = x.len() as f32 / sr;

    // Frames zero-padded four times so the low rows, narrower than one bin, are read between
    // bins rather than in steps of a whole bin.
    let frame = frame_len(sr);
    let n_fft = frame * 4;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n_fft);
    let window = hann(frame);
    let rows = row_reads(f_min, f_max, height, sr, n_fft);

    let mut db = vec![f32::MIN; (width * height) as usize];
    let mut buf = vec![Complex::new(0.0f32, 0.0); n_fft];
    for col in 0..width {
        let centre = ((col as f32 + 0.5) / width as f32 * x.len() as f32) as isize;
        let start = centre - frame as isize / 2;
        for (i, slot) in buf.iter_mut().enumerate() {
            let v = if i < frame { usize::try_from(start + i as isize).ok().and_then(|j| x.get(j)).copied().unwrap_or(0.0) * window[i] } else { 0.0 };
            *slot = Complex::new(v, 0.0);
        }
        fft.process(&mut buf);
        for (r, read) in rows.iter().enumerate() {
            let p = read.power(&buf);
            db[r * width as usize + col as usize] = 10.0 * p.max(1e-20).log10();
        }
    }
    // Digital silence has no loudest point to count down from: it stays black.
    let top = db.iter().copied().fold(f32::MIN, f32::max);
    let levels: Vec<f32> = if top < SILENT_DB {
        vec![0.0; db.len()]
    } else {
        db.iter().map(|&d| ((d - (top - range_db)) / range_db).clamp(0.0, 1.0)).collect()
    };
    let rgb = levels.iter().flat_map(|&v| colour(v)).collect();
    let mut s = Spectrogram { width, height, f_min_hz: f_min, f_max_hz: f_max, duration_s, levels, rgb };
    for b in bands {
        s.draw_band(b);
    }
    for o in overlays {
        s.draw_overlay(o);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn tone(hz: f32, seconds: f32) -> Vec<f32> {
        (0..(seconds * SR as f32) as usize).map(|i| 0.5 * (2.0 * PI * hz * i as f32 / SR as f32).sin()).collect()
    }

    /// Row with the highest level in column `x`.
    fn loudest_row(s: &Spectrogram, x: u32) -> u32 {
        (0..s.height).max_by(|&a, &b| s.level(x, a).total_cmp(&s.level(x, b))).unwrap()
    }

    fn png_size(png: &[u8]) -> (u32, u32, png::ColorType) {
        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let reader = decoder.read_info().unwrap();
        let info = reader.info();
        (info.width, info.height, info.color_type)
    }

    #[test]
    fn the_picture_has_the_asked_size_and_decodes_as_png() {
        let opts = SpectrogramOptions { width: 300, height: 120, ..Default::default() };
        let s = render(&tone(440.0, 1.0), SR, &opts, &[], &[]);
        assert_eq!((s.width, s.height), (300, 120));
        assert_eq!(png_size(&s.to_png().unwrap()), (300, 120, png::ColorType::Rgb));
        let tiny = render(&tone(440.0, 0.2), SR, &SpectrogramOptions { width: 1, height: 9999, ..Default::default() }, &[], &[]);
        assert_eq!((tiny.width, tiny.height), (MIN_SIZE.0, MAX_SIZE.1), "sizes are clamped");
    }

    #[test]
    fn a_known_tone_lands_on_its_row() {
        for hz in [110.0, 1000.0, 3000.0] {
            let s = render(&tone(hz, 1.0), SR, &SpectrogramOptions::default(), &[], &[]);
            let want = s.row_of(hz).unwrap();
            for x in [s.width / 4, s.width / 2, 3 * s.width / 4] {
                let got = loudest_row(&s, x);
                assert!(got.abs_diff(want) <= 1, "{hz} Hz: loudest row {got}, expected {want}");
            }
        }
        let s = render(&tone(1000.0, 1.0), SR, &SpectrogramOptions::default(), &[], &[]);
        assert!(s.row_of(250.0).unwrap() > s.row_of(1000.0).unwrap(), "low frequencies sit lower in the picture");
    }

    #[test]
    fn a_tone_change_moves_rows_at_the_right_time() {
        let mut x = tone(300.0, 1.0);
        x.extend(tone(2400.0, 1.0));
        let s = render(&x, SR, &SpectrogramOptions::default(), &[], &[]);
        let first = loudest_row(&s, s.column_of(0.5).unwrap());
        let second = loudest_row(&s, s.column_of(1.5).unwrap());
        assert!(first.abs_diff(s.row_of(300.0).unwrap()) <= 1);
        assert!(second.abs_diff(s.row_of(2400.0).unwrap()) <= 1);
    }

    #[test]
    fn overlays_and_bands_are_drawn_where_they_belong() {
        let x = tone(1000.0, 1.0);
        let line = Overlay { label: "F1".into(), color: F1_COLOR, points: (0..100).map(|i| (i as f32 * 0.01, Some(500.0))).collect() };
        let band = BandMarker { label: "RESO 2".into(), hz: 2000.0, color: BAND_COLOR };
        let s = render(&x, SR, &SpectrogramOptions::default(), &[line], &[band]);
        let row = s.row_of(500.0).unwrap();
        let col = s.column_of(0.5).unwrap();
        assert_eq!(s.pixel(col, row), F1_COLOR);
        let band_row = s.row_of(2000.0).unwrap();
        let marked = (0..s.width).filter(|&x| s.pixel(x, band_row) == BAND_COLOR).count();
        assert!(marked > s.width as usize / 2 && marked < s.width as usize, "dashed: {marked} of {}", s.width);
        assert_ne!(s.pixel(col, s.row_of(4000.0).unwrap()), F1_COLOR, "nothing drawn elsewhere");
    }

    #[test]
    fn the_same_take_gives_the_same_bytes() {
        let x = tone(700.0, 0.5);
        let a = render(&x, SR, &SpectrogramOptions::default(), &[], &[]).to_png().unwrap();
        let b = render(&x, SR, &SpectrogramOptions::default(), &[], &[]).to_png().unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn silence_renders_black() {
        let s = render(&vec![0.0; SR as usize], SR, &SpectrogramOptions::default(), &[], &[]);
        assert_eq!(s.pixel(10, 10), [0, 0, 0]);
    }
}
