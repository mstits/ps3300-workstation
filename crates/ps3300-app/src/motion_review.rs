//! Offline review of saved WAVs. The caller owns the cancellation flag.
//! Reading never opens a device or sends controls. A cancellation discards
//! the whole set, including a result still being scored when the flag changed.
#[path = "motion_review/evidence.rs"]
pub mod evidence;
#[path = "motion_review/log.rs"]
pub(crate) mod log;
#[cfg(test)]
pub(crate) use log::fixture;
use ps3300_audio::wav::{self, TimedEnvelope};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

type Verify<'a> = dyn Fn(&Value, [u8; 3]) -> Result<(), String> + 'a;

/// Extra checks when attributing the takes to the currently selected section.
/// The CLI can still align older logs and compare unlabelled captures.
pub(crate) struct Session<'a> {
    cancelled: &'a AtomicBool,
    reference_frames: usize,
    verify: &'a Verify<'a>,
    order: String,
    keys: Option<[u8; 3]>,
    captures: HashSet<u64>,
}

fn active(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("Review cancelled.".into());
    }
    Ok(())
}

/// The returned order and per-take scores follow the selected file order.
pub fn review(
    reference: &[TimedEnvelope],
    paths: &[PathBuf],
    cancelled: &AtomicBool,
    verify: impl Fn(&Value, [u8; 3]) -> Result<(), String>,
) -> Result<(evidence::Report, String, [u8; 3]), String> {
    active(cancelled)?;
    if !matches!(paths.len(), 4 | 6) {
        return Err("Choose two or three WAV takes of each version, A and B.".into());
    }
    if !(24..=160).contains(&reference.len()) {
        return Err("Select a WAV section lasting 600 to 4000 ms.".into());
    }
    let mut session = Session {
        cancelled,
        reference_frames: reference.len(),
        verify: &verify,
        order: String::new(),
        keys: None,
        captures: HashSet::new(),
    };
    let mut files = HashSet::new();
    let mut takes = Vec::with_capacity(paths.len());
    for (i, path) in paths.iter().enumerate() {
        active(cancelled)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let actual = path.canonicalize().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("Can’t find {name}."),
            _ => format!("{name}: {e}"),
        })?;
        if !files.insert(actual) {
            return Err(format!("{name}: the same file was selected twice."));
        }
        let frames = take(path, Some(&mut session)).map_err(|e| format!("{name}: {e}"))?;
        for earlier in &paths[..i] {
            if same_wav(earlier, path, cancelled)? {
                return Err(format!(
                    "{name}: this is the same file as an earlier take. Choose a separate recording."
                ));
            }
        }
        takes.push(frames);
    }
    active(cancelled)?;
    let report = evidence::compare(reference, &takes, Some(&session.order))?;
    active(cancelled)?;
    Ok((
        report,
        session.order,
        session.keys.ok_or("Missing panel keys")?,
    ))
}

fn bounded(path: &Path, mib: u64) -> Result<(), String> {
    let meta = path.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > mib * 1024 * 1024 {
        return Err(format!("Choose a regular file up to {mib} MiB."));
    }
    Ok(())
}

const WAV_MIB: u64 = 48;

// At most six files. Compare equal-length pairs only up to the first
// differing chunk. Neither a copy nor a hard link is an independent take.
fn same_wav(a: &Path, b: &Path, cancelled: &AtomicBool) -> Result<bool, String> {
    active(cancelled)?;
    let open = |path: &Path| -> Result<_, String> {
        let error = |e| format!("{}: {e}", path.display());
        let file = File::open(path).map_err(error)?;
        let meta = file.metadata().map_err(error)?;
        if !meta.is_file() || meta.len() > WAV_MIB * 1024 * 1024 {
            return Err(format!("{}: WAV changed during review.", path.display()));
        }
        Ok((file, meta.len()))
    };
    let (mut left, mut remaining) = open(a)?;
    let (mut right, size) = open(b)?;
    if remaining != size {
        return Ok(false);
    }
    let (mut x, mut y) = ([0; 8192], [0; 8192]);
    while remaining > 0 {
        active(cancelled)?;
        let n = x.len().min(remaining as usize);
        left.read_exact(&mut x[..n])
            .map_err(|e| format!("{}: {e}", a.display()))?;
        right
            .read_exact(&mut y[..n])
            .map_err(|e| format!("{}: {e}", b.display()))?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(true)
}

// Use the host estimate so a quiet opening cannot shift an entire take.
// Input latency is unknown. The files must be complete untrimmed captures.
pub(crate) fn take(
    path: &Path,
    review: Option<&mut Session<'_>>,
) -> Result<Vec<TimedEnvelope>, String> {
    let log = path.with_file_name(format!(
        "{}_sends.json",
        path.file_stem().ok_or("Missing name")?.to_string_lossy()
    ));
    let log_err = |e: String| {
        format!(
            "{}: {e}",
            log.file_name().unwrap_or_default().to_string_lossy()
        )
    };
    if review.is_some() {
        // A full minute of mono 32-bit samples at 192 kHz fits in 48 MiB.
        bounded(path, WAV_MIB)?;
        bounded(&log, 8).map_err(log_err)?;
    }
    let bytes = std::fs::read(&log).map_err(|e| log_err(e.to_string()))?;
    let j: Value = serde_json::from_slice(&bytes).map_err(|e| log_err(e.to_string()))?;
    let cancelled = review.as_ref().map(|s| s.cancelled);
    let frame_limit = review.as_ref().map_or(160, |s| s.reference_frames);
    if let Some(flag) = cancelled {
        active(flag)?;
    }
    let (samples, sr) = wav::read_mono(path, None)?;
    let (end, on) = if let Some(session) = review {
        active(session.cancelled)?;
        if samples.iter().any(|x| !x.is_finite() || x.abs() > 1.) {
            return Err("Check the WAV levels. Samples must be finite and within ±1.".into());
        }
        if let Some(audio) = j["audio_rewind"].get("single_wav") {
            if audio["input"] != "synth" || audio["live"] != true {
                return Err("Choose a take from the live synth input.".into());
            }
            if audio["sample_rate"] != sr
                || audio["frames"] != samples.len()
                || audio["crc32_f32_le"] != wav::samples_crc32(&samples)
            {
                return Err("The WAV samples do not match this send log.".into());
            }
        }
        let group = match j["playback"].as_str() {
            Some("WAV fast detail") => 'A',
            Some("WAV fast detail · my synth") => 'B',
            _ => {
                return Err(
                    "Use a standard A or my synth B playback without timing correction.".into(),
                );
            }
        };
        let (end, on, keys, id) =
            log::check(path, &j, samples.len(), sr, session.reference_frames)?;
        if !session.captures.insert(id) {
            return Err("Two files contain the same capture.".into());
        }
        if session.keys.is_some_and(|previous| previous != keys) {
            return Err("Choose takes with the same LEFT, CENTER and RIGHT keys.".into());
        }
        (session.verify)(&j, keys)?;
        active(session.cancelled)?;
        session.keys = Some(keys);
        session.order.push(group);
        (end, on)
    } else {
        let end = j["audio_rewind"]["estimated_end_ms"][0]
            .as_f64()
            .ok_or("Missing audio clock")?;
        let on = j["messages"]
            .as_array()
            .ok_or("Missing messages")?
            .iter()
            .find(|m| m[4] == "note_on" && m[7] == "accepted")
            .and_then(|m| m[1].as_f64())
            .ok_or("No note-on")?;
        (end, on)
    };
    if !(16000..=192000).contains(&sr) || end <= on {
        return Err("Invalid take".into());
    }
    let start = samples
        .len()
        .checked_sub(((end - on) * sr as f64 / 1000.).round() as usize)
        .ok_or("Note outside recording")?;
    let reader = ps3300_audio::voice::LiveVoice::new(sr, -65.);
    // The model schedules each frame at its observation time. LiveVoice needs
    // pulse history but reads the envelope near the END of that history.
    let start = window_start(start, reader.window_len(), sr).ok_or("Missing pre-roll")?;
    samples[start..]
        .windows(reader.window_len())
        .step_by(sr as usize / 40)
        .take(frame_limit)
        .map(|w| {
            if let Some(flag) = cancelled {
                active(flag)?;
            }
            let f = reader.read(w);
            Ok((
                f.envelope_db.map(|v| {
                    let peak = v.iter().copied().fold(f32::MIN, f32::max);
                    v.map(|x| x - peak)
                }),
                f.level_dbfs,
            ))
        })
        .collect()
}
fn window_start(note: usize, history: usize, rate: u32) -> Option<usize> {
    // Centre the 20 ms level window on the keyframe. The asymmetric spectral
    // window has pitch-dependent weighting, so this is an approximation.
    note.checked_add((rate as f32 * ps3300_audio::voice::LIVE_LEVEL_S * 0.5).round() as usize)?
        .checked_sub(history)
}
#[test]
fn first_observation_is_at_note_on_not_one_buffer_later() {
    assert_eq!(window_start(48000, 5760, 48000), Some(42720));
    assert_eq!(window_start(0, 5760, 48000), None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    // Temporary files use the real take reader, log checker and 25 ms windows.
    struct Captures {
        dir: PathBuf,
        paths: Vec<PathBuf>,
        reference: Vec<TimedEnvelope>,
    }
    impl Drop for Captures {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
    impl Captures {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "ps3300-motion-review-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            let mut set = Self {
                dir,
                paths: vec![],
                reference: vec![(Some([0.; 28]), -20.); 40],
            };
            for (i, condition) in ["B", "A", "A", "B", "B", "A"].iter().enumerate() {
                let samples: Vec<_> = (0..124_800)
                    .map(|n| {
                        let phase = std::f32::consts::TAU * 130.8 * n as f32 / 48000. + i as f32;
                        0.2 * phase.sin() + 0.1 * (phase * 2.).sin()
                    })
                    .collect();
                let id = 1_700_000_000_000_000_000 + i as u64 * 10_000_000_000;
                let path = set.dir.join(format!("take-{id}.wav"));
                ps3300_audio::wav::write_mono(&path, &samples, 48000).unwrap();
                let mut report = fixture(id, set.reference.len());
                if *condition == "B" {
                    report["playback"] = "WAV fast detail · my synth".into();
                }
                fs::write(
                    path.with_file_name(format!("take-{id}_sends.json")),
                    report.to_string(),
                )
                .unwrap();
                set.paths.push(path);
            }
            set
        }

        fn companion(&self, i: usize) -> PathBuf {
            let path = &self.paths[i];
            path.with_file_name(format!(
                "{}_sends.json",
                path.file_stem().unwrap().to_string_lossy()
            ))
        }

        fn change(&self, i: usize, edit: impl FnOnce(&mut serde_json::Value)) {
            let path = self.companion(i);
            let mut log = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            edit(&mut log);
            fs::write(path, log.to_string()).unwrap();
        }

        fn refused(&self, problem: &str) {
            let err = review(
                &self.reference,
                &self.paths[..4],
                &AtomicBool::new(false),
                |_, _| Ok(()),
            )
            .unwrap_err();
            assert!(err.contains(problem), "{err}");
        }
    }

    #[test]
    fn a_single_changed_sample_or_mic_log_cannot_pass_on_a_timestamp() {
        let mut set = Captures::new();
        let (mut x, rate) = wav::read_mono(&set.paths[0], None).unwrap();
        set.change(0, |j| {
            j["audio_rewind"]["single_wav"] = serde_json::json!({
                "input":"synth","live":true,"sample_rate":rate,"frames":x.len(),
                "crc32_f32_le":wav::samples_crc32(&x)
            });
        });
        let before = x[0];
        x[0] = 0.25;
        wav::write_mono(&set.paths[0], &x, rate).unwrap();
        set.refused("samples");
        x[0] = before;
        wav::write_mono(&set.paths[0], &x, rate).unwrap();
        set.change(0, |j| {
            j["audio_rewind"]["single_wav"]["input"] = "mic".into()
        });
        set.refused("synth");
        set.change(0, |j| {
            j["audio_rewind"]["single_wav"]["input"] = "synth".into();
            j["audio_rewind"]["single_wav"]["live"] = false.into();
        });
        set.refused("synth");
        set.change(0, |j| j["audio_rewind"]["single_wav"]["live"] = true.into());
        let renamed = set.dir.join("my phrase.wav");
        fs::rename(&set.paths[0], &renamed).unwrap();
        fs::rename(set.companion(0), set.dir.join("my phrase_sends.json")).unwrap();
        set.paths[0] = renamed;
        review(
            &set.reference,
            &set.paths,
            &AtomicBool::new(false),
            |_, _| Ok(()),
        )
        .unwrap();
    }

    #[test]
    fn infer_saved_order_and_check_each_take_against_the_selected_section() {
        let set = Captures::new();
        let calls = std::cell::Cell::new(0);
        for n in [4, 6] {
            calls.set(0);
            let (report, order, keys) = review(
                &set.reference,
                &set.paths[..n],
                &AtomicBool::new(false),
                |_, keys| {
                    calls.set(calls.get() + 1);
                    assert_eq!(keys, [48, 48, 72]);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(order, &"BAABBA"[..n]);
            assert_eq!(keys, [48, 48, 72]);
            assert_eq!(calls.get(), n);
            assert_eq!(report.frames, vec![Some([n / 2; 2]); 40]);
            assert_eq!(report.verdict, Some(evidence::Verdict::Inconclusive));
        }
    }

    #[test]
    fn refuse_wrong_section_and_stop_on_cancellation_during_verification() {
        let set = Captures::new();
        let cancelled = AtomicBool::new(false);
        let err = review(&set.reference, &set.paths, &cancelled, |_, _| {
            Err("Wrong section".into())
        })
        .unwrap_err();
        assert!(err.contains("Wrong section"), "{err}");
        let err = review(&set.reference, &set.paths, &cancelled, |_, _| {
            assert!(!cancelled.swap(true, Ordering::Relaxed));
            Ok(())
        })
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
    }

    #[test]
    fn refuse_wrong_playback_and_unbalanced_repeats() {
        let set = Captures::new();
        set.change(0, |j| j["playback"] = "WAV fast detail".into());
        set.refused("equal");
        set.change(0, |j| {
            j["playback"] = "WAV fast detail · my synth copy".into()
        });
        set.refused("playback");
    }

    #[test]
    fn files_and_capture_ids_must_both_be_independent() {
        let mut set = Captures::new();
        set.paths[1] = set.paths[0].clone();
        set.refused("same file");
        let folder = set.dir.join("copy");
        fs::create_dir(&folder).unwrap();
        let copy = folder.join(set.paths[0].file_name().unwrap());
        fs::copy(&set.paths[0], &copy).unwrap();
        fs::copy(
            set.companion(0),
            folder.join(set.companion(0).file_name().unwrap()),
        )
        .unwrap();
        set.paths[1] = copy;
        set.refused("same capture");
    }

    #[test]
    fn two_logs_cannot_turn_one_copied_wav_into_two_takes() {
        let set = Captures::new();
        fs::copy(&set.paths[0], &set.paths[1]).unwrap();
        set.refused("same file");
    }

    #[test]
    #[cfg(unix)]
    fn two_logs_cannot_turn_one_hard_linked_wav_into_two_takes() {
        let set = Captures::new();
        fs::remove_file(&set.paths[1]).unwrap();
        fs::hard_link(&set.paths[0], &set.paths[1]).unwrap();
        set.refused("same file");
    }

    #[test]
    fn reject_different_panel_keys() {
        let set = Captures::new();
        set.change(1, |j| {
            j["messages"][1][5] = "90 31 30".into();
            j["messages"][4][5] = "80 31 00".into();
        });
        set.refused("keys");
    }

    #[test]
    fn bad_audio_and_missing_companions_identify_the_problem_file() {
        let set = Captures::new();
        let mut samples = vec![0.1; 124_800];
        samples[0] = 1.1;
        ps3300_audio::wav::write_mono(&set.paths[0], &samples, 48000).unwrap();
        set.refused("levels");
        fs::remove_file(set.companion(0)).unwrap();
        set.refused("_sends.json");
        fs::remove_file(&set.paths[0]).unwrap();
        set.refused("Can’t find take-1700000000000000000.wav.");
    }
}
