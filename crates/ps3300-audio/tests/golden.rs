//! The golden fixtures (`ps3300_audio::fixtures`) read back through the analysers to the values
//! they were built with. Each test reads the checked-in WAV, not a fresh render, so the files
//! themselves are what is held to the numbers.

use ps3300_audio::analysis::{NoteWindow, cell, compare};
use ps3300_audio::fixtures::{self, SAMPLE_RATE};
use ps3300_audio::{Analyzer, GesturePath, PitchTracker, voice, wav};

/// Writes every fixture into `tests/fixtures/`. Run only to change them on purpose.
#[test]
#[ignore]
fn write_fixtures() {
    std::fs::create_dir_all(fixtures::dir()).unwrap();
    for f in &fixtures::ALL {
        fixtures::write_pcm16(&fixtures::path(f.file), &(f.render)()).unwrap();
    }
}

fn load(file: &str) -> Vec<f32> {
    let (x, sr) = wav::read_mono(&fixtures::path(file), None).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(sr, SAMPLE_RATE, "{file}");
    x
}

fn whole(midi: f32, seconds: f32) -> NoteWindow {
    NoteWindow { expected_midi: midi, start_s: 0.0, off_s: seconds - 0.01, end_s: seconds }
}

#[test]
fn the_checked_in_files_are_what_the_generators_make_and_stay_small() {
    let mut bytes = 0;
    for f in &fixtures::ALL {
        let path = fixtures::path(f.file);
        bytes += std::fs::metadata(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).len();
        let on_disk = load(f.file);
        let fresh = (f.render)();
        assert_eq!(on_disk.len(), fresh.len(), "{}: length", f.file);
        // One 16-bit step plus rounding: the render is in f32, the file in 16-bit PCM.
        let worst = on_disk.iter().zip(&fresh).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(worst <= 1.5 / 32768.0, "{} differs from its generator by {worst}; write the fixtures again if that is meant", f.file);
    }
    assert!(bytes < 200_000, "fixtures take {bytes} bytes");
}

#[test]
fn the_sawtooth_reads_its_pitch_and_partials_at_one_over_n() {
    let x = load("saw_c3.wav");
    let a = Analyzer::new(SAMPLE_RATE).analyze_note(&x, &whole(fixtures::SAW_MIDI, fixtures::SAW_S as f32));
    assert!(a.is_ok(), "{a:?}");
    assert!(a.cents_off.unwrap().abs() <= 2.0, "pitch {:?} cents off", a.cents_off);
    for (k, got) in a.harmonics_db.iter().enumerate() {
        let n = k as u32 + 2;
        let want = fixtures::saw_partial_db(n);
        let got = got.unwrap_or_else(|| panic!("h{n} not read"));
        assert!((got - want).abs() <= 0.3, "h{n}: {got} dB against {want:.2}");
    }
    // Nothing below the fundamental: both read near the floor, far under h1.
    assert!(a.octave_below_db.unwrap() < -40.0, "{:?}", a.octave_below_db);
    assert!(a.fifth_below_db.unwrap() < -35.0, "{:?}", a.fifth_below_db);
    let v = a.vibrato.expect("held long enough for a vibrato reading");
    assert!(v.depth_cents < 1.0 && !v.beating_suspected, "a steady tone has no vibrato: {v:?}");
}

#[test]
fn compare_finds_no_difference_between_the_sawtooth_and_itself() {
    let x = load("saw_c3.wav");
    let a = Analyzer::new(SAMPLE_RATE).analyze_note(&x, &whole(fixtures::SAW_MIDI, fixtures::SAW_S as f32));
    let c = compare(&a, &a);
    let present = c.harmonic_cells.iter().filter(|k| **k == cell::PRESENT).count();
    assert_eq!(present, 7, "h2 to h8 all present: {:?}", c.harmonic_cells);
    for d in c.harmonic_diff_db.iter().flatten() {
        assert_eq!(*d, 0.0);
    }
}

#[test]
fn the_vowel_reads_its_formants_within_five_percent() {
    let x = load("vowel_ah.wav");
    let v = voice::analyze(&x, SAMPLE_RATE);
    let f = v.timbre.formants.clone().unwrap_or_else(|| panic!("no formants: {:?}", v.timbre));
    let [(f1, _), (f2, _), (f3, _)] = voice::synthetic::AH;
    let near = |got: f32, want: f32| (got - want).abs() <= 0.05 * want;
    assert!(near(f.f1_hz, f1), "F1 {} against {f1}", f.f1_hz);
    assert!(near(f.f2_hz, f2), "F2 {} against {f2}", f.f2_hz);
    assert!(f.f3_hz.is_some_and(|g| near(g, f3)), "F3 {:?} against {f3}", f.f3_hz);
    assert!(!v.timbre.closed_mouth_hum);
    assert_eq!(v.notes.len(), 1, "{:?}", v.notes);
    assert_eq!(v.notes[0].nearest, fixtures::VOWEL_MIDI as u8);
}

#[test]
fn the_swell_rises_at_its_built_slope_on_one_pitch() {
    let x = load("swell_a3.wav");
    let path = GesturePath::new(PitchTracker::new(SAMPLE_RATE, 100.0, 600.0).track(&x, 0.0, fixtures::SWELL_S as f32));
    let at = |t: f32| path.frames.iter().find(|f| (f.t_s - t).abs() < 1e-3).copied().unwrap();
    // Inside the ramp, clear of its ends by one 10 ms level window.
    let (a, b) = (at(0.15), at(0.5));
    let slope = (b.level_dbfs - a.level_dbfs) / (b.t_s - a.t_s);
    let want = (-fixtures::SWELL_FROM_DB / (fixtures::SWELL_TOP_S - fixtures::SWELL_START_S)) as f32;
    assert!((slope - want).abs() <= 3.0, "{slope} dB/s against {want}");
    let held = at(0.8).level_dbfs;
    assert!((at(0.6).level_dbfs - held).abs() < 0.3, "flat after the top");
    // Up to the tail fade: the last frame's window runs past the end of the file.
    for f in path.frames.iter().filter(|f| f.level_dbfs > path.peak_dbfs - 30.0 && f.t_s <= 0.95) {
        let m = f.midi.unwrap_or_else(|| panic!("unvoiced at {}", f.t_s));
        assert!((m - fixtures::SWELL_MIDI).abs() < 0.05, "{m} at {}", f.t_s);
    }
    // The held-note reader: 10 % to 90 % of the held amplitude is -20 dB to -0.92 dB on the ramp.
    let a = Analyzer::new(SAMPLE_RATE).analyze_note(
        &x,
        &NoteWindow { expected_midi: fixtures::SWELL_MIDI, start_s: fixtures::SWELL_START_S as f32, off_s: 0.99, end_s: 1.0 },
    );
    let ramp_s = (fixtures::SWELL_TOP_S - fixtures::SWELL_START_S) / -fixtures::SWELL_FROM_DB;
    let want_ms = ((20.0 + 20.0 * 0.9f64.log10()) * ramp_s * 1000.0) as f32;
    assert!((a.attack_ms.unwrap() - want_ms).abs() <= 15.0, "attack {:?} ms against {want_ms:.0}", a.attack_ms);
}

#[test]
fn the_vibrato_reads_its_rate_and_depth_and_is_not_called_beating() {
    let x = load("vibrato_a3.wav");
    let a = Analyzer::new(SAMPLE_RATE).analyze_note(&x, &whole(fixtures::VIBRATO_MIDI, fixtures::VIBRATO_S as f32));
    let v = a.vibrato.expect("vibrato read");
    assert!((f64::from(v.rate_hz) - fixtures::VIBRATO_HZ).abs() <= 0.2, "{v:?}");
    // The 85 ms analysis frame spans half a 6 Hz cycle and smooths the swing: 44 cents read for 50.
    assert!((40.0..=52.0).contains(&v.depth_cents), "{v:?}");
    assert!(!v.beating_suspected, "{v:?}");
    let sung = voice::analyze(&x, SAMPLE_RATE);
    assert_eq!(sung.notes.len(), 1, "{:?}", sung.notes);
    let sv = sung.notes[0].vibrato.clone().expect("the voice reader sees the vibrato too");
    assert!((f64::from(sv.rate_hz) - fixtures::VIBRATO_HZ).abs() <= 0.2, "{sv:?}");
    assert!((f64::from(sv.depth_cents) - fixtures::VIBRATO_CENTS).abs() <= 5.0, "{sv:?}");
}

#[test]
fn the_beating_pair_reads_as_beating_at_the_difference_frequency() {
    let x = load("beating_a3.wav");
    let a = Analyzer::new(SAMPLE_RATE).analyze_note(&x, &whole(57.0, fixtures::BEAT_S as f32));
    let v = a.vibrato.expect("modulation read");
    let beat = fixtures::BEAT_HIGH_HZ - fixtures::BEAT_LOW_HZ;
    assert!((f64::from(v.rate_hz) - beat).abs() <= 0.2, "{v:?}");
    assert!(v.beating_suspected && v.level_swing_db >= 1.5, "{v:?}");
}

/// The narrow-band beat estimator on the same file: the fundamentals beat at the difference,
/// 3 Hz, and the second partials (440 and 446 Hz) at twice it. The weaker tone is at half the
/// level, so the envelope swings by about that share.
#[test]
fn the_beat_estimator_reads_the_fixture_at_each_coincidence() {
    let x = load("beating_a3.wav");
    let beat = fixtures::BEAT_HIGH_HZ - fixtures::BEAT_LOW_HZ;
    for (k, center) in [(1.0, fixtures::BEAT_LOW_HZ), (2.0, 2.0 * fixtures::BEAT_LOW_HZ)] {
        let r = ps3300_audio::beat::estimate(&x, SAMPLE_RATE, center, ps3300_audio::beat::BeatOptions::default()).unwrap();
        assert!((r.rate_hz - k * beat).abs() / (k * beat) < 0.01, "partial {k}: {r:?}");
        assert!(r.confidence > 0.9 && (r.depth - fixtures::BEAT_RATIO).abs() < 0.1, "partial {k}: {r:?}");
    }
}
