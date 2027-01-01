//! WAV in and out: reference clips are read to mono, takes are written as
//! mono 32-bit float.

use crate::consent::{Recording, Source};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Check for accidental mismatches between a mono take and its send log.
/// CRC-32 on the little-endian f32 samples, independent of the WAV header.
/// Call only on a file worker, never the audio callback.
pub fn samples_crc32(samples: &[f32]) -> u32 {
    let mut crc = crc32fast::Hasher::new();
    let mut bytes = [0u8; 4096];
    for part in samples.chunks(bytes.len() / 4) {
        for (out, value) in bytes.chunks_exact_mut(4).zip(part) {
            out.copy_from_slice(&value.to_le_bytes());
        }
        crc.update(&bytes[..part.len() * 4]);
    }
    crc.finalize()
}

#[test]
fn sample_checksum_preserves_float_bits_and_a_partial_chunk() {
    let samples = [0., -0., 0.75, -1., 0.25].repeat(223);
    let crc = samples_crc32(&samples);
    let bytes = samples.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
    assert_eq!(crc, crc32fast::hash(&bytes));
    assert_ne!(crc, samples_crc32(&samples[1..]));
    assert_ne!(samples_crc32(&[-0.]), samples_crc32(&[0.]));
}

/// Read a WAV file. `channel` (0-based) picks one channel; `None` averages them all.
pub fn read_mono(path: &Path, channel: Option<u16>) -> Result<(Vec<f32>, u32), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    read_mono_file(path, file, channel)
}

/// Decode the same open file inspected by [`source`]. The path is only for errors.
pub fn read_mono_file(path: &Path, mut file: std::fs::File, channel: Option<u16>) -> Result<(Vec<f32>, u32), String> {
    use std::io::{BufReader, Seek};
    file.rewind().map_err(|e| format!("{}: {e}", path.display()))?;
    let mut r = hound::WavReader::new(BufReader::new(file)).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = r.spec();
    let chans = usize::from(spec.channels.max(1));
    if let Some(c) = channel
        && c >= spec.channels
    {
        return Err(format!("{} has {} channels; channel {} asked", path.display(), spec.channels, c + 1));
    }
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample.clamp(1, 32) - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<Result<_, _>>()
        }
    }
    .map_err(|e| format!("{}: {e}", path.display()))?;
    let mono = interleaved
        .chunks(chans)
        .filter(|f| f.len() == chans)
        .map(|f| match channel {
            Some(c) => f[usize::from(c)],
            None => f.iter().sum::<f32>() / chans as f32,
        })
        .collect();
    Ok((mono, spec.sample_rate))
}

/// Read a WAV file's opening to mono and, in the same pass, the largest
/// absolute sample of the whole file: the caller scores the opening and can
/// gate the file's whole level without holding a long recording in memory.
/// The head is the first `head_s` seconds (rounded up to whole frames) and
/// the peak walks every sample; a trailing partial frame is dropped, as
/// [`read_mono`] drops one. Returns (head samples, peak, sample rate).
pub fn read_mono_head_and_peak(path: &Path, channel: Option<u16>, head_s: f64) -> Result<(Vec<f32>, f32, u32), String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = r.spec();
    let chans = usize::from(spec.channels.max(1));
    if let Some(c) = channel
        && c >= spec.channels
    {
        return Err(format!("{} has {} channels; channel {} asked", path.display(), spec.channels, c + 1));
    }
    let interleaved: Box<dyn Iterator<Item = Result<f32, hound::Error>> + '_> = match spec.sample_format {
        hound::SampleFormat::Float => Box::new(r.samples::<f32>()),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample.clamp(1, 32) - 1)) as f32;
            Box::new(r.samples::<i32>().map(move |s| s.map(|v| v as f32 * scale)))
        }
    };
    let head_frames = (head_s.max(0.0) * f64::from(spec.sample_rate)).ceil() as u64;
    let mut head: Vec<f32> = Vec::new();
    let mut peak: f32 = 0.0;
    let mut frame: Vec<f32> = Vec::with_capacity(chans);
    for s in interleaved {
        let s = s.map_err(|e| format!("{}: {e}", path.display()))?;
        frame.push(s);
        if frame.len() == chans {
            let v = match channel {
                Some(c) => frame[usize::from(c)],
                None => frame.iter().sum::<f32>() / chans as f32,
            };
            peak = peak.max(v.abs());
            if (head.len() as u64) < head_frames {
                head.push(v);
            }
            frame.clear();
        }
    }
    Ok((head, peak, spec.sample_rate))
}

/// Write a take as mono 32-bit float. The samples go to a new file beside
/// `path`, created only if nothing has that name, and that file is then
/// renamed onto `path`. A symlink or hard link found at `path` is replaced,
/// never written through, even one put there after the path was checked.
pub fn write_mono(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    write_recording(path, samples, sample_rate, &Recording::local(Source::Unclassified))
}

/// A private RIFF chunk outside the audio data. It follows the samples so
/// ordinary WAV readers see exactly the same signal. Missing means unknown.
pub(crate) fn mark_source(file: &mut std::fs::File, source: Source) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    let id = match source {
        Source::Synth => b"SYNT",
        Source::Microphone => b"MIC ",
        Source::Replay => b"PLAY",
        Source::Unclassified => return Ok(()),
    };
    let end = file.seek(SeekFrom::End(0))?;
    let size = u32::try_from(end + 4).map_err(|_| std::io::Error::other("take exceeds RIFF size"))?;
    file.write_all(b"ps3s\x04\0\0\0")?;
    file.write_all(id)?;
    file.seek(SeekFrom::Start(4))?;
    file.write_all(&size.to_le_bytes())
}

/// Inspect the source marker. Pass `&mut file` to keep the handle for [`read_mono_file`].
pub fn source(mut reader: impl std::io::Read + std::io::Seek) -> Source {
    use std::io::SeekFrom;
    let mut header = [0; 12];
    let mut tag = [0; 12];
    if reader.rewind().is_err() || reader.read_exact(&mut header).is_err() || &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Source::Unclassified;
    }
    let size = u32::from_le_bytes(header[4..8].try_into().unwrap()) as u64;
    let Ok(offset) = reader.seek(SeekFrom::End(-12)) else { return Source::Unclassified };
    if offset + 4 != size || reader.read_exact(&mut tag).is_err() || &tag[..8] != b"ps3s\x04\0\0\0" {
        return Source::Unclassified;
    }
    // A tail inside the audio itself never counts as a metadata chunk.
    let mut next = 12;
    let mut chunk = [0; 8];
    for _ in 0..32 {
        if next == offset {
            return match &tag[8..] {
                b"SYNT" => Source::Synth,
                b"PLAY" => Source::Replay,
                b"MIC " => Source::Microphone,
                _ => Source::Unclassified,
            };
        }
        if next > offset || reader.seek(SeekFrom::Start(next)).is_err() || reader.read_exact(&mut chunk).is_err() {
            break;
        }
        let len = u32::from_le_bytes(chunk[4..].try_into().unwrap()) as u64;
        next += 8 + len + len % 2;
    }
    Source::Unclassified
}

pub fn file_source(path: &Path) -> Source {
    std::fs::File::open(path).map(source).unwrap_or(Source::Unclassified)
}

/// How long a WAV plays by its header, seconds. No sample is read. None if [`read_mono_file`] cannot
/// read it.
pub fn seconds(mut reader: impl std::io::Read + std::io::Seek) -> Option<f64> {
    reader.rewind().ok()?;
    let wav = hound::WavReader::new(std::io::BufReader::new(reader)).ok()?;
    let rate = wav.spec().sample_rate;
    (rate > 0).then(|| f64::from(wav.duration()) / f64::from(rate))
}

pub fn write_recording(path: &Path, samples: &[f32], sample_rate: u32, recording: &Recording) -> Result<(), String> {
    recording.check()?;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let name = path.file_name().ok_or_else(|| fail(&"not a file name"))?;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let part = dir.join(format!(".{}.{}-{n}.part", name.to_string_lossy(), std::process::id()));
    let spec = hound::WavSpec { channels: 1, sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let written = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&part).map_err(|e| fail(&e))?;
        let mut w = hound::WavWriter::new(std::io::BufWriter::new(&mut file), spec).map_err(|e| fail(&e))?;
        for s in samples {
            w.write_sample(*s).map_err(|e| fail(&e))?;
        }
        w.finalize().map_err(|e| fail(&e))?;
        mark_source(&mut file, recording.source).map_err(|e| fail(&e))?;
        drop(file);
        recording.check()?;
        std::fs::rename(&part, path).map_err(|e| fail(&e))?;
        if recording.source == Source::Microphone {
            tracing::info!("saved microphone WAV to {}", path.display());
        }
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

/// Median level-independent voiced envelope. Local reference only, bounded to avoid
/// allocating long files or constructing an FFT at an invalid sample rate.
pub fn reference_shape(path: &Path) -> Result<([f32; 28], usize), String> {
    let (goal, n, _) = reference_motion(path)?;
    Ok((goal, n))
}

/// Peak-relative spectral envelope (absent in gaps) and input level in dBFS.
pub type TimedEnvelope = (Option<[f32; 28]>, f32);
/// Return the full analysis median, voiced frame count and up to four seconds
/// of motion in 50 ms steps beginning at the first voiced frame.
pub fn reference_motion(path: &Path) -> Result<([f32; 28], usize, Vec<TimedEnvelope>), String> {
    let (goal,n,frames) = reference_detail(path)?;
    Ok((goal,n,frames.into_iter().step_by(2).collect()))
}

/// Median envelope, voiced window count and up to four seconds of motion.
pub type ReferenceDetail = ([f32; 28], usize, Vec<TimedEnvelope>);

/// One bounded span of a local WAV. Indices are zero-based.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReferenceSpan {
    pub index: usize,
    pub last: usize,
    pub start_s: f64,
    pub end_s: f64,
    /// Centre of the pitch window in the first usable spectral frame,
    /// in seconds from the start of the file.
    pub first_pitch_s: Option<f64>,
}

/// Retain every 25 ms observation for fast gestures. Start with the
/// first section that can contain the opening sound and its movement.
pub fn reference_detail(path: &Path) -> Result<ReferenceDetail, String> {
    reference_section(path, None)?.1.ok_or_else(|| "No steady pitched sound. Try a clear held vowel.".into())
}

/// With no explicit choice, skip only a quiet lead. The cheap pass reads
/// levels, never infers voicing. Limit pitch and spectral work to 15 s.
/// Keep the span even on an empty section so the player can try another.
pub fn reference_section(path: &Path, requested: Option<usize>) -> Result<(ReferenceSpan, Option<ReferenceDetail>), String> {
    let meta = path.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > 32 * 1024 * 1024 {
        return Err("Choose a WAV under 32 MB.".into());
    }
    let (x, sr) = read_mono(path, None)?;
    if !(16000..=192000).contains(&sr) || x.iter().any(|v| !v.is_finite() || v.abs() > 1.) {
        return Err("Check the WAV sample rate and levels.".into());
    }
    let reader = crate::voice::LiveVoice::new(sr, -55.);
    let rate = sr as usize;
    let hop = rate / 40;
    let length = rate * 15;
    // Use whole hops, including at 44.1 kHz. Neighbouring sections
    // overlap by at least four seconds. Clamp a stale selection if
    // a file was shortened between requests.
    let stride = 440 * hop;
    let last = x.len().saturating_sub(length).div_ceil(stride);
    let index = requested.unwrap_or_else(|| {
        if last == 0 { return 0; }
        x.windows(reader.window_len()).step_by(hop)
            .position(|w| reader.reaches_gate(w))
            .map_or(0, |i| i * hop / stride)
    }).min(last);
    let start = index * stride;
    let end = (start + length).min(x.len());
    let mut span = ReferenceSpan {
        index,
        last,
        start_s: start as f64 / f64::from(sr),
        end_s: end as f64 / f64::from(sr),
        first_pitch_s: None,
    };
    let mut rows = vec![];
    let mut motion = vec![];

    for (i, w) in x[start..end].windows(reader.window_len()).step_by(hop).enumerate() {
        let f = reader.read(w);
        let env = f
            .envelope_db
            .filter(|v| v.iter().all(|x| x.is_finite()))
            .map(|v| {
                let peak = v.iter().copied().fold(f32::MIN, f32::max);
                v.map(|x| x - peak)
            });
        if let Some(v) = env {
            if rows.is_empty() {
                let end_s = (start + i * hop + w.len()) as f64 / f64::from(sr);
                span.first_pitch_s = Some(end_s - f64::from(reader.centre_lag_ms().1) / 1000.);
            }
            rows.push(v);
        }
        if !rows.is_empty() && motion.len() < 160 {
            motion.push((env, f.level_dbfs));
        }
    }
    let n = rows.len();
    if n < 6 {
        return Ok((span, None));
    }
    Ok((span, Some((
        std::array::from_fn(|i| {
            rows.sort_unstable_by(|a, b| a[i].total_cmp(&b[i]));
            rows[n / 2][i]
        }),
        n,
        motion,
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each clip has a long, quiet lead. Previously one had no usable
    /// frames and the other lost the end of the first sung note.
    #[test]
    fn reference_after_a_quiet_lead_has_the_complete_motion() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/voice");
        for name in ["sing1.wav", "sing1b.wav"] {
            let (_, n, detail) = reference_detail(&corpus.join(name)).unwrap();
            assert_eq!(detail.len(), 160, "{name}");
            assert!(n > 100, "{name}");
            assert!(detail[0].0.is_some());
        }
    }

    #[test]
    fn reference_sections_keep_the_input_grid_and_allow_a_manual_choice() {
        use crate::voice::synthetic::{AH, vowel};
        let dir = std::env::temp_dir().join(format!("ps3300-wav-sections-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("boundary.wav");
        let sr = 44_100;
        let mut x = vec![0.; 14 * sr as usize];
        x.extend(vowel(sr, 5., 48., &AH));
        write_mono(&path, &x, sr).unwrap();
        let (end, full) = reference_section(&path, None).unwrap();
        assert_eq!((end.index, end.last), (1, 1));
        let (_, _, motion) = full.unwrap();
        assert_eq!(motion.len(), 160);
        let (start, opening) = reference_section(&path, Some(0)).unwrap();
        assert_eq!((start.index, start.last), (0, 1));
        let first = opening.unwrap().2;
        assert!(!first.is_empty() && first.len() < motion.len());
        assert_eq!(start.first_pitch_s, end.first_pitch_s);
        assert!((end.first_pitch_s.unwrap() - 14.).abs() < 0.05);
        assert!(first == motion[..first.len()], "the overlapping analysis hops must coincide");
        // Rescan the same path after an external replacement.
        write_mono(&path, &x[..sr as usize], sr).unwrap();
        let (short, empty) = reference_section(&path, Some(usize::MAX)).unwrap();
        assert_eq!((short.index, short.last), (0, 0));
        assert_eq!(short.first_pitch_s, None);
        assert!(empty.is_none());
        assert!(reference_detail(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The head stops where `head_s` says and the peak still sees the whole
    /// file: a loud sample past the head is found without the file held whole.
    #[test]
    fn head_and_peak_bounded_by_the_head() {
        let dir = std::env::temp_dir().join(format!("ps3300-wav-head-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("h.wav");
        let x: Vec<f32> = (0..480).map(|i| if i == 400 { 0.9 } else { (i as f32 * 0.1).sin() * 0.5 }).collect();
        write_mono(&p, &x, 48_000).unwrap();
        // 0.005 s at 48 kHz is 240 frames: the head stops there, the peak reads on.
        let (head, peak, sr) = read_mono_head_and_peak(&p, None, 0.005).unwrap();
        assert_eq!(sr, 48_000);
        assert_eq!(head.len(), 240);
        assert!((peak - 0.9).abs() < 1e-6, "{peak}");
        let (whole, whole_peak, _) = read_mono_head_and_peak(&p, None, 0.02).unwrap();
        assert_eq!(whole, x);
        assert!((whole_peak - 0.9).abs() < 1e-6, "{whole_peak}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_mono_file_decodes_the_checked_take_after_path_replacement() {
        let dir = std::env::temp_dir().join(format!("ps3300-wav-checked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("take.wav");
        write_recording(&path, &[0.25, -0.5], 48_000, &Recording::local(Source::Synth)).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        assert_eq!(source(&mut file), Source::Synth);
        write_recording(&path, &[0.75], 16_000, &Recording::local(Source::Microphone)).unwrap();
        assert_eq!(file_source(&path), Source::Microphone);
        assert_eq!(read_mono_file(&path, file, None).unwrap(), (vec![0.25, -0.5], 48_000));
        assert_eq!(read_mono(&path, Some(0)).unwrap(), (vec![0.75], 16_000));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn round_trips_a_take() {
        let dir = std::env::temp_dir().join(format!("ps3300-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.wav");
        let x: Vec<f32> = (0..480).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
        write_mono(&p, &x, 48_000).unwrap();
        let (y, sr) = read_mono(&p, None).unwrap();
        assert_eq!(sr, 48_000);
        assert_eq!(y, x);
        assert!(read_mono(&p, Some(1)).is_err(), "mono file has no second channel");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A link at the target, a hard link or a symlink planted after the path
    /// was checked, is replaced by the take; the file it led to is untouched,
    /// and no temporary file is left behind.
    #[cfg(unix)]
    #[test]
    fn a_link_at_the_target_is_replaced_not_written_through() {
        let base = std::env::temp_dir().join(format!("ps3300-wav-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (jail, outside) = (base.join("recordings"), base.join("outside"));
        std::fs::create_dir_all(&jail).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("victim.wav");
        let take = vec![0.25f32; 480];

        std::fs::write(&victim, b"keep").unwrap();
        std::fs::hard_link(&victim, jail.join("hard.wav")).unwrap();
        write_mono(&jail.join("hard.wav"), &take, 48_000).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep", "the hard link's other name is untouched");
        assert_eq!(read_mono(&jail.join("hard.wav"), None).unwrap().0, take);

        std::os::unix::fs::symlink(&victim, jail.join("soft.wav")).unwrap();
        write_mono(&jail.join("soft.wav"), &take, 48_000).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep", "the symlink was not followed");
        assert!(!std::fs::symlink_metadata(jail.join("soft.wav")).unwrap().file_type().is_symlink());
        assert_eq!(read_mono(&jail.join("soft.wav"), None).unwrap().0, take);

        let names: Vec<String> = std::fs::read_dir(&jail).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".part")), "{names:?}");
        assert!(write_mono(&base.join("missing/dir/x.wav"), &take, 48_000).is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
