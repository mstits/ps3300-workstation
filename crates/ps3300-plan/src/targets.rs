//! What each frame of a clip should sound like: its level in every sixth-octave band from 250 Hz
//! up, and the level of every harmonic of a voiced frame.

use crate::analysis::HOP_S;
use crate::dsp::{self, Spectra};
use crate::laws::{BANDS, edges};
use crate::table::Table;

pub use crate::analysis::harmonic_amps;

/// The seconds of sound one frame's band levels are read from.
pub const BAND_WINDOW_S: f64 = 0.012;
/// The transform length the noise targets use.
pub const BAND_NFFT: usize = 2048;

/// Reads band levels from segments of one length at one sample rate.
pub struct BandReader {
    taper: Vec<f64>,
    /// 2 over the transform length times the taper's energy.
    scale_under: f64,
    nfft: usize,
    /// First bin of each band, and one past the last band's.
    first_bin: [usize; BANDS + 1],
    power: Vec<f64>,
}

impl BandReader {
    pub fn new(segment_len: usize, sr: usize, nfft: usize) -> BandReader {
        let taper = dsp::hanning(segment_len);
        let mut squares = Vec::new();
        let scale_under = nfft as f64 * dsp::sum_of_products(&taper, &taper, &mut squares);
        // Bin k sits at k times this many Hz, worked as numpy's `rfftfreq` works it.
        let bin_hz = 1.0 / (nfft as f64 * (1.0 / sr as f64));
        let bins = nfft / 2 + 1;
        let mut first_bin = [bins; BANDS + 1];
        for (edge, first) in edges().iter().zip(first_bin.iter_mut()) {
            *first = (0..bins).find(|&k| k as f64 * bin_hz >= *edge).unwrap_or(bins);
        }
        BandReader { taper, scale_under, nfft, first_bin, power: Vec::new() }
    }

    /// Mean-square power in each grid band of one segment under a Hann window, dB. A sine of
    /// amplitude A reads 20 log10(A) - 3. A band that holds no bin reads -160.
    pub fn read(&mut self, segment: &[f64], spectra: &mut Spectra, out: &mut [f64]) {
        spectra.powers(segment, &self.taper, self.nfft, &mut self.power);
        for value in &mut self.power {
            *value = *value * 2.0 / self.scale_under;
        }
        for (level, ends) in out.iter_mut().zip(self.first_bin.windows(2)) {
            let bins = &self.power[ends[0]..ends[1]];
            *level = if bins.is_empty() { -160.0 } else { 10.0 * (dsp::sum(bins) + 1e-16).log10() };
        }
    }
}

/// Band levels of one segment, dB: [`BandReader::read`] for a caller with one segment to read.
pub fn band_levels(segment: &[f64], sr: usize, nfft: usize) -> [f64; BANDS] {
    let mut out = [0.0; BANDS];
    BandReader::new(segment.len(), sr, nfft).read(segment, &mut Spectra::new(), &mut out);
    out
}

/// Band levels of every frame of a clip, dB, from 12 ms centred on the frame's start.
pub fn band_targets(x: &[f64], sr: usize, frames: usize) -> Table {
    let hop = (HOP_S * sr as f64) as usize;
    let width = (BAND_WINDOW_S * sr as f64) as usize;
    let mut padded = vec![0.0; width / 2];
    padded.extend_from_slice(x);
    padded.resize(padded.len() + width + hop, 0.0);
    let mut reader = BandReader::new(width, sr, BAND_NFFT);
    let mut spectra = Spectra::new();
    let mut target = Table::filled(frames, BANDS, 0.0);
    for i in 0..frames {
        reader.read(&padded[i * hop..i * hop + width], &mut spectra, target.row_mut(i));
    }
    target
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::laws::grid;
    use std::f64::consts::PI;

    #[test]
    fn a_tone_reads_3_db_under_its_amplitude_in_its_own_band() {
        let hz = grid()[12];
        let segment: Vec<f64> = (0..4096).map(|n| 0.5 * (2.0 * PI * hz * n as f64 / 48000.0).sin()).collect();
        let levels = band_levels(&segment, 48000, 4096);
        // 20 log10(0.5) - 3.01 = -9.03 dB.
        assert!((levels[12] + 9.03).abs() < 0.05, "{}", levels[12]);
        assert!(levels[20] < -60.0 && levels[4] < -60.0, "{} {}", levels[20], levels[4]);
    }

    #[test]
    fn every_frame_of_a_clip_gets_its_bands() {
        let hz = grid()[20];
        let x: Vec<f64> = (0..9600).map(|n| 0.25 * (2.0 * PI * hz * n as f64 / 48000.0).sin()).collect();
        let target = band_targets(&x, 48000, 20);
        assert_eq!((target.rows(), target.cols), (20, BANDS));
        // 20 log10(0.25) - 3.01 = -15.05 dB. A 12 ms window spreads a tone over its neighbours,
        // so the band itself reads a little under.
        assert!((target.row(10)[20] + 15.05).abs() < 0.5, "{}", target.row(10)[20]);
        // The first frame's window is half outside the clip: about 3 dB less, as the Hann
        // window's energy sits in its middle.
        assert!(target.row(0)[20] < target.row(10)[20] - 1.0);
    }
}
