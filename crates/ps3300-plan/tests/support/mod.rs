//! Shared by the parity tests and the parity example: reads what `tests/reference/stage_dump.py`
//! wrote for a clip, runs the same stages here and measures how far each lands from Python's.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use ps3300_plan::analysis::{self, Class, Tracks};
use ps3300_plan::dsp::Spectra;
use ps3300_plan::npy::{Array, Npz};
use ps3300_plan::table::Table;
use ps3300_plan::targets;
use ps3300_plan::voiced::HARMONICS;

/// Where the synthetic fixtures are.
pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures")
}

/// The first channel of a 48 kHz WAV, full scale at 1, read as the Python package reads it.
pub fn read_wav(path: &Path) -> Result<(Vec<f64>, usize), String> {
    let mut reader = hound::WavReader::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let samples: Result<Vec<f64>, hound::Error> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().step_by(channels).map(|s| s.map(f64::from)).collect(),
        hound::SampleFormat::Int if spec.bits_per_sample == 8 => {
            return Err(format!("{}: 8-bit samples are not read", path.display()));
        }
        hound::SampleFormat::Int => {
            let full_scale = 2f64.powi(i32::from(spec.bits_per_sample) - 1);
            reader.samples::<i32>().step_by(channels).map(|s| s.map(|v| f64::from(v) / full_scale)).collect()
        }
    };
    let samples = samples.map_err(|error| format!("{}: {error}", path.display()))?;
    if spec.sample_rate != 48000 {
        return Err(format!("{}: {} Hz, and the laws were measured at 48000", path.display(), spec.sample_rate));
    }
    Ok((samples, spec.sample_rate as usize))
}

/// What Python made of one clip.
pub struct Reference {
    pub name: String,
    pub samples: Vec<f64>,
    pub sr: usize,
    pub stages: Npz,
    pub dir: PathBuf,
}

impl Reference {
    /// The dump of the clip `name` in `dir`, with the clip itself from `wav`.
    pub fn load(dir: &Path, name: &str, wav: &Path) -> Result<Reference, String> {
        let (samples, sr) = read_wav(wav)?;
        let path = dir.join(format!("{name}.npz"));
        let bytes = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let stages = Npz::parse(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Reference { name: name.to_string(), samples, sr, stages, dir: dir.to_path_buf() })
    }

    /// One of the two synthetic fixtures.
    pub fn fixture(name: &str) -> Reference {
        let dir = fixtures();
        Reference::load(&dir, name, &dir.join(format!("{name}.wav"))).expect("a fixture")
    }

    pub fn array(&self, name: &str) -> &Array {
        self.stages.get(name).unwrap_or_else(|error| panic!("{}: {error}", self.name))
    }

    pub fn has(&self, name: &str) -> bool {
        self.stages.get(name).is_ok()
    }

    pub fn numbers(&self, name: &str) -> &[f64] {
        &self.array(name).data
    }

    pub fn flags(&self, name: &str) -> Vec<bool> {
        self.numbers(name).iter().map(|&value| value != 0.0).collect()
    }

    pub fn table(&self, name: &str) -> Table {
        let array = self.array(name);
        Table::from_data(array.shape.get(1).copied().unwrap_or(1).max(1), array.data.clone())
    }

    pub fn number(&self, name: &str) -> f64 {
        self.array(name).scalar().unwrap_or_else(|| panic!("{}: {name} is not one number", self.name))
    }

    pub fn frames(&self) -> usize {
        self.number("frames") as usize
    }

    pub fn classes(&self, name: &str) -> Vec<Class> {
        self.numbers(name)
            .iter()
            .map(|&value| match value as i64 {
                1 => Class::Voiced,
                2 => Class::Unvoiced,
                _ => Class::Silent,
            })
            .collect()
    }

    /// The tracks Python's front end gave.
    pub fn tracks(&self) -> Tracks {
        Tracks {
            frames: self.frames(),
            level: self.numbers("an_level").to_vec(),
            low: self.numbers("an_low").to_vec(),
            hi: self.numbers("an_hi").to_vec(),
            voiced: self.flags("voiced"),
            f0: self.numbers("f0").to_vec(),
            strength: self.numbers("an_strength").to_vec(),
            formants: self.table("an_formants"),
            peak_db: self.number("an_peak_db"),
        }
    }
}

/// One measured difference from Python and the most it may be.
#[derive(Clone, Debug)]
pub struct Row {
    pub stage: &'static str,
    pub what: String,
    /// The difference: a largest gap in the unit named in `what`, or a count.
    pub value: f64,
    /// The most `value` may be for the stage to count as the same.
    pub bar: f64,
}

impl Row {
    pub fn holds(&self) -> bool {
        self.value <= self.bar
    }

    pub fn line(&self) -> String {
        format!("{:<10} {:<52} {:>12.3e}  bar {:>9.1e}  {}", self.stage, self.what, self.value, self.bar, if self.holds() { "ok" } else { "OVER" })
    }
}

pub fn row(stage: &'static str, what: &str, value: f64, bar: f64) -> Row {
    Row { stage, what: what.to_string(), value, bar }
}

/// The largest gap between two rows of numbers, and how many places hold a number in one and
/// nan in the other. Two rows of different length count every missing place.
pub fn gap(got: &[f64], want: &[f64]) -> (f64, usize) {
    let mut largest = 0.0f64;
    let mut unlike = got.len().abs_diff(want.len());
    for (a, b) in got.iter().zip(want) {
        match (a.is_nan(), b.is_nan()) {
            (true, true) => {}
            (false, false) => {
                if a.is_infinite() || b.is_infinite() {
                    if a != b {
                        unlike += 1;
                    }
                } else {
                    largest = largest.max((a - b).abs());
                }
            }
            _ => unlike += 1,
        }
    }
    (largest, unlike)
}

/// How many places two rows differ in.
pub fn differing<T: PartialEq>(got: &[T], want: &[T]) -> usize {
    got.len().abs_diff(want.len()) + got.iter().zip(want).filter(|(a, b)| a != b).count()
}

/// Two rows for a pair of float arrays: the largest gap under `bar`, and no place where only one
/// holds a number.
pub fn compare(rows: &mut Vec<Row>, stage: &'static str, what: &str, got: &[f64], want: &[f64], bar: f64) {
    let (largest, unlike) = gap(got, want);
    rows.push(row(stage, what, largest, bar));
    if unlike > 0 {
        rows.push(row(stage, &format!("{what}: places where only one holds a number"), unlike as f64, 0.0));
    }
}

fn cents(got: &[f64], want: &[f64]) -> (f64, usize) {
    let to_cents = |hz: &[f64]| hz.iter().map(|value| 1200.0 * value.log2()).collect::<Vec<f64>>();
    gap(&to_cents(got), &to_cents(want))
}

/// The analysis and the targets, each step from the clip itself, against Python's.
pub fn analysis_rows(reference: &Reference) -> Vec<Row> {
    let mut rows = Vec::new();
    let (x, sr) = (&reference.samples[..], reference.sr);
    let stage = "analysis";

    let (pitch_f0, pitch_strength) = analysis::pitch(x, sr);
    let unequal = differing(&pitch_f0, reference.numbers("pitch_f0"));
    rows.push(row(stage, "pitch path: frames on another lag", unequal as f64, 0.0));
    compare(&mut rows, stage, "pitch strength", &pitch_strength, reference.numbers("pitch_strength"), 1e-9);

    let candidates = analysis::formant_candidates(x, sr);
    let counts: Vec<f64> = candidates.iter().map(|found| found.len() as f64).collect();
    let unequal = differing(&counts, reference.numbers("cand_count"));
    rows.push(row(stage, "formant candidates: frames with another count", unequal as f64, 0.0));
    if unequal == 0 {
        let centres: Vec<f64> = candidates.iter().flatten().map(|pair| pair.0).collect();
        let widths: Vec<f64> = candidates.iter().flatten().map(|pair| pair.1).collect();
        compare(&mut rows, stage, "formant candidate centres, Hz", &centres, reference.numbers("cand_hz"), 1e-5);
        compare(&mut rows, stage, "formant candidate bandwidths, Hz", &widths, reference.numbers("cand_bw"), 1e-5);
    }
    let path = analysis::track_formants(&candidates[..reference.frames().min(candidates.len())]);
    compare(&mut rows, stage, "formant path, Hz", &path.data, reference.numbers("formants_path"), 1e-5);

    let analyzed = analysis::analyze(x, sr);
    compare(&mut rows, stage, "level, dB", &analyzed.level, reference.numbers("an_level"), 1e-9);
    compare(&mut rows, stage, "low band, dB", &analyzed.low, reference.numbers("an_low"), 1e-7);
    compare(&mut rows, stage, "high band, dB", &analyzed.hi, reference.numbers("an_hi"), 1e-7);
    compare(&mut rows, stage, "formants after the median, Hz", &analyzed.formants.data, reference.numbers("an_formants"), 1e-5);
    rows.push(row(stage, "voicing before corrections: frames that differ", differing(&analyzed.voiced, &reference.flags("an_voiced")) as f64, 0.0));

    let refined = analysis::refine_f0(x, sr, reference.numbers("refine_in_f0"), &reference.flags("refine_in_voiced"), &mut Spectra::new());
    let (largest, unlike) = cents(&refined, reference.numbers("refine_out"));
    rows.push(row(stage, "refined pitch from Python's coarse pitch, cents", largest, 1e-9));
    rows.push(row(stage, "refined pitch: places where only one holds a number", unlike as f64, 0.0));

    let tracks = analysis::front_end(x, sr, 3);
    rows.push(row(stage, "voicing: frames that differ", differing(&tracks.voiced, &reference.flags("voiced")) as f64, 0.0));
    let (largest, unlike) = cents(&tracks.f0, reference.numbers("f0"));
    rows.push(row(stage, "pitch, cents", largest, 1e-9));
    rows.push(row(stage, "pitch: places where only one holds a number", unlike as f64, 0.0));
    let classes = analysis::classify(&tracks);
    rows.push(row(stage, "classes before the hiss rule: frames that differ", differing(&classes, &reference.classes("classes_first")) as f64, 0.0));

    let stage = "targets";
    let target = targets::band_targets(x, sr, tracks.frames);
    compare(&mut rows, stage, "band levels, dB", &target.data, reference.numbers("target"), 1e-6);
    if reference.has("pitch_everywhere") {
        let (low, top) = analysis::periodicity(x, sr, reference.numbers("pitch_everywhere"));
        compare(&mut rows, stage, "low band periodicity at Python's pitch", &low, reference.numbers("periodic_low"), 1e-7);
        // The hiss rule reads periodicity in frames classed voiced, so those are held to the
        // tight bar. In a silent frame beside a sound the top band's envelope is the filters'
        // ringing at the size of rounding, and what is left after its running mean comes off
        // follows the last bits of the transform: there the two differ by up to 6e-4.
        let read: Vec<bool> = reference.classes("classes_first").iter().map(|class| *class == Class::Voiced).collect();
        let only_read = |values: &[f64]| values.iter().zip(&read).filter(|(_, read)| **read).map(|(value, _)| *value).collect::<Vec<f64>>();
        compare(
            &mut rows,
            stage,
            "top band periodicity at Python's pitch, voiced frames",
            &only_read(&top),
            &only_read(reference.numbers("periodic_top")),
            1e-7,
        );
        compare(&mut rows, stage, "top band periodicity at Python's pitch, every frame", &top, reference.numbers("periodic_top"), 5e-3);
    }
    let voiced: Vec<bool> = reference.classes("classes").iter().map(|class| *class == Class::Voiced).collect();
    let harmonics = targets::harmonic_amps(x, sr, reference.numbers("f0"), &voiced, HARMONICS, 4.0, &mut Spectra::new());
    compare(&mut rows, stage, "harmonic levels at Python's pitch, dB", &harmonics.data, reference.numbers("harmonics"), 1e-6);
    rows
}
