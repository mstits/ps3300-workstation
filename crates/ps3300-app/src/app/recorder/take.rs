//! Read the stopped recorder's synth entry, header and optional source label. Never
//! follow a path from a manifest. A second inspection detects a replacement
//! before opening the local player. Once opened, it reads the paths itself.

use std::fs::{self, File, Metadata};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use ps3300_mcp::session_tools::{MANIFEST_FORMAT, MANIFEST_VERSION, MAX_SESSION_S};
use rustix::fs::{Mode, OFlags, open, openat};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Take {
    pub(super) name: String,
    pub(super) seconds: f64,
    pub(super) warning: Option<String>,
    manifest: Stamp,
    wave: Stamp,
}

#[derive(Debug, Clone, PartialEq)]
struct Stamp {
    id: (u64, u64),
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

#[cfg(test)]
pub(super) fn example(name: &str, seconds: f64, warning: Option<String>) -> Take {
    let wave = Stamp { id: (0, 0), bytes: 0, modified: (0, 0), changed: (0, 0) };
    Take { name: name.into(), seconds, warning, manifest: wave.clone(), wave }
}

impl Stamp {
    fn single(m: Metadata) -> Option<Self> {
        (m.is_file() && m.nlink() == 1).then(|| Self {
            id: (m.dev(), m.ino()),
            bytes: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
}

/// Read before the rest: only the app that saved a later version knows what the rest of it means.
#[derive(Deserialize)]
struct Head {
    format: String,
    version: u32,
}

/// Skip events, patches, device names and the rest of the replay data.
#[derive(Deserialize)]
struct Session {
    name: String,
    state: String,
    stems: Vec<Stem>,
}

#[derive(Deserialize)]
struct Stem {
    name: String,
    file: String,
    samples: Option<u32>,
    sample_rate: Option<u32>,
    lost_samples: Option<u64>,
    reached_cap: Option<bool>,
    trouble: Option<String>,
}

const AUDIO: &str = "synth.wav";
const INFO: &str = "manifest.json";
const DATE: &str = "%Y-%m-%d-%H%M%S";
const MAX_MANIFEST: u64 = 4 << 20;

pub(super) fn inspect(root: &Path, folder: &Path) -> Result<Take, String> {
    let name = super::take_name(folder);
    let invalid = "Choose a recording in its original session folder.";
    if !root.is_absolute()
        || (folder != root.join(&name) && folder != root.canonicalize().map_err(|_| invalid)?.join(&name))
        || !jiff::civil::DateTime::strptime(DATE, &name).is_ok_and(|d| d.strftime(DATE).to_string() == name)
    {
        return Err(invalid.into());
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let sessions = open(root, flags | OFlags::DIRECTORY, Mode::empty()).map_err(|_| invalid)?;
    let dir = openat(&sessions, name.as_str(), flags | OFlags::DIRECTORY, Mode::empty()).map_err(|_| invalid)?;
    let read = |file: &str| {
        let f = File::from(openat(&dir, file, flags, Mode::empty()).ok()?);
        let stamp = Stamp::single(f.metadata().ok()?)?;
        Some((f, stamp))
    };
    let (info, manifest) = read(INFO).ok_or("Keep the original manifest.json with the recording.")?;
    if manifest.bytes > MAX_MANIFEST {
        return Err("Manifest exceeds 4 MiB. Use Show files to inspect the recording.".into());
    }
    let incomplete = "Choose a finished recording with a matching manifest.";
    let mut bytes = Vec::new();
    info.take(MAX_MANIFEST + 1).read_to_end(&mut bytes).map_err(|_| incomplete)?;
    if bytes.len() as u64 != manifest.bytes || !bytes.trim_ascii_start().starts_with(b"{") {
        return Err(incomplete.into());
    }
    let head: Head = serde_json::from_slice(&bytes).map_err(|_| incomplete)?;
    if head.format != MANIFEST_FORMAT {
        return Err(incomplete.into());
    }
    if head.version > MANIFEST_VERSION {
        return Err("A newer version of this app saved this recording. Update the app to compare it. Nothing was changed.".into());
    }
    let m: Session = serde_json::from_slice(&bytes).map_err(|_| incomplete)?;
    if head.version != MANIFEST_VERSION || m.name != name || m.state != "stopped" {
        return Err(incomplete.into());
    }
    let wrong = "Expected one synth track named synth.wav.";
    // Recorder stems are bare filenames. A second entry such as
    // ./synth.wav can claim the same file as the synth under another role.
    if m.stems.iter().any(|s| Path::new(&s.file).file_name().and_then(|n| n.to_str()) != Some(&s.file)) {
        return Err(wrong.into());
    }
    let mut matches = m.stems.iter().filter(|s| s.name.eq_ignore_ascii_case("synth") || s.file.eq_ignore_ascii_case(AUDIO));
    let s = matches.next().ok_or(wrong)?;
    if s.name != "synth" || s.file != AUDIO || matches.next().is_some() {
        return Err(wrong.into());
    }
    let (Some(n), Some(rate), Some(lost), Some(cap)) = (s.samples, s.sample_rate, s.lost_samples, s.reached_cap) else {
        return Err(incomplete.into());
    };
    let (mut audio, wave) = read(AUDIO).ok_or("Keep the original synth.wav with the recording.")?;
    let mut h = [0_u8; 68];
    if audio.read_exact(&mut h).is_err() || !matches_wave(&h, n, rate, wave.bytes, &mut audio) {
        return Err("The synth WAV format or length differs from the recording.".into());
    }
    for (file, stamp) in [(INFO, &manifest), (AUDIO, &wave)] {
        if fs::symlink_metadata(folder.join(file)).ok().and_then(Stamp::single).as_ref() != Some(stamp) {
            return Err("Recording changed while reading. Check the files and try again.".into());
        }
    }
    let mut faults = Vec::new();
    if lost > 0 {
        faults.push(format!("{lost} lost samples"));
    }
    if let Some(detail) = &s.trouble {
        // Never copy free-form device names or paths to the page. Older
        // recorders only reported a stopped or substantially short input.
        let gap = detail.contains("input gap");
        let error = detail.contains("stream error");
        if gap {
            faults.push("input gap".into());
        }
        if error {
            faults.push("stream error".into());
        }
        if !gap && !error {
            faults.push("input trouble".into());
        }
    }
    if cap {
        faults.push("recording limit reached".into());
    }
    let warning = (!faults.is_empty()).then(|| format!("Check timing · {}", faults.join(" · ")));
    Ok(Take { name, seconds: f64::from(n) / f64::from(rate), warning, manifest, wave })
}

/// FileTake uses hound's mono 32-bit IEEE float WAVEFORMATEXTENSIBLE layout.
fn matches_wave(h: &[u8; 68], samples: u32, rate: u32, bytes: u64, audio: &mut File) -> bool {
    use ps3300_audio::{consent::Source, wav};
    let data = 4 * u64::from(samples);
    let u32_at = |i: usize| u64::from(u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]));
    samples > 0
        && u64::from(samples) <= MAX_SESSION_S * u64::from(rate)
        && (bytes == data + 68 || bytes == data + 80)
        && &h[..4] == b"RIFF"
        && u32_at(4) + 8 == bytes
        && &h[8..16] == b"WAVEfmt "
        && u32_at(16) == 40
        && h[20..24] == [254, 255, 1, 0]
        && u32_at(24) == u64::from(rate)
        && u32_at(28) == 4 * u64::from(rate)
        && h[32..44] == [4, 0, 32, 0, 22, 0, 32, 0, 1, 0, 0, 0]
        && h[44..60] == [3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
        && &h[60..64] == b"data"
        && u32_at(64) == data
        // Older window takes end with the data. Verify any extra chunk on this same open file.
        && (bytes == data + 68 || wav::source(audio) == Source::Synth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;

    const NAME: &str = "2026-12-27-113010";

    struct Fixture {
        root: PathBuf,
        folder: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let root = ps3300_core::test_dir::fresh(&format!("compare-{tag}"));
            fs::create_dir(&root).unwrap();
            let folder = root.join(NAME);
            fs::create_dir(&folder).unwrap();
            let f = Self { root, folder };
            f.manifest(|_| ());
            ps3300_audio::wav::write_mono(&f.folder.join("synth.wav"), &[0.; 123], 16000).unwrap();
            f
        }

        fn manifest(&self, change: impl FnOnce(&mut Value)) {
            let mut m = json!({
                "format":"ps3300-session", "version":1, "state":"stopped", "name":NAME,
                "stems":[{"name":"synth","file":"synth.wav","samples":123,"sample_rate":16000,"lost_samples":0,"reached_cap":false},
                         {"name":"mic","file":"mic.wav"}]
            });
            change(&mut m);
            fs::write(self.folder.join("manifest.json"), m.to_string()).unwrap();
        }

        fn take(&self) -> Result<Take, String> {
            inspect(&self.root, &self.folder)
        }
    }

    #[test]
    fn use_sample_count_and_report_only_synth_timing_without_opening_a_mic_track() {
        let f = Fixture::new("warning");
        let t = f.take().unwrap();
        assert_eq!(t.name, NAME);
        assert_eq!(t.seconds, 123.0 / 16000.0);
        assert_eq!(t.warning, None);
        f.manifest(|m| {
            m["stems"][0]["lost_samples"] = json!(3);
            m["stems"][0]["trouble"] = json!("private device detail");
            m["stems"][0]["reached_cap"] = json!(true);
        });
        let w = f.take().unwrap().warning.unwrap();
        assert!(w.contains("3 lost samples") && w.contains("input trouble") && w.contains("limit") && !w.contains("private"), "{w}");
        f.manifest(|m| m["stems"][0]["trouble"] = json!("1 input gap (about 320 frames missing), 1 stream error. Private device."));
        let w = f.take().unwrap().warning.unwrap();
        assert!(w.contains("input gap") && w.contains("stream error") && !w.contains("Private"), "{w}");
    }

    #[test]
    fn require_one_finished_synth_track_in_its_own_session() {
        let f = Fixture::new("manifest");
        for (key, bad) in [("state", json!("recording")), ("version", json!(true)), ("name", json!("other"))] {
            f.manifest(|m| m[key] = bad);
            assert!(f.take().is_err(), "{key}");
        }
        for (key, bad) in [
            ("file", json!("mic.wav")), ("name", json!("mic")), ("samples", json!(u64::MAX)),
            ("sample_rate", json!(48000)), ("lost_samples", json!(-1)), ("reached_cap", json!(0)),
        ] {
            f.manifest(|m| m["stems"][0][key] = bad);
            assert!(f.take().is_err(), "{key}");
        }
        f.manifest(|m| m["stems"][1]["file"] = json!("synth.wav"));
        assert!(f.take().is_err());
        for file in ["SyNtH.WaV", "./synth.wav", "../2026-12-27-113010/synth.wav"] {
            f.manifest(|m| m["stems"][1]["file"] = json!(file));
            assert!(f.take().is_err(), "ambiguous track {file}");
        }
        fs::remove_file(f.folder.join("manifest.json")).unwrap();
        assert!(f.take().is_err());
    }

    /// A recording that a newer app saved is refused with what to do about it, also where this app could
    /// not have read the rest of the file. A file of another format is not, whatever version it gives.
    /// Seen failing with the version among the other checks, with the rest read first, with the format
    /// not looked at, and with a version of 0 let through.
    #[test]
    fn a_recording_a_newer_app_saved_says_to_update_the_app() {
        let f = Fixture::new("newer");
        let newer = "A newer version of this app saved this recording. Update the app to compare it. Nothing was changed.";
        let other = "Choose a finished recording with a matching manifest.";
        for (change, says) in [
            (json!({"version": 2}), newer),
            (json!({"version": 2, "state": "kept", "stems": {"synth": "synth.wav"}}), newer),
            (json!({"version": 2, "format": "a list"}), other),
            (json!({"version": 0}), other),
        ] {
            f.manifest(|m| m.as_object_mut().unwrap().extend(change.as_object().unwrap().clone()));
            assert_eq!(f.take().unwrap_err(), says, "{change}");
        }
    }

    #[test]
    fn comparison_accepts_only_the_synth_source_after_the_samples() {
        let f = Fixture::new("marked");
        let path = f.folder.join("synth.wav");
        let mut bytes = fs::read(&path).unwrap();
        bytes.extend_from_slice(b"ps3s\x04\0\0\0SYNT");
        let size = u32::try_from(bytes.len() - 8).unwrap();
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        fs::write(&path, &bytes).unwrap();
        f.take().unwrap();
        for tag in [b"MIC ", b"PLAY", b"????"] {
            let offset = bytes.len() - 4;
            bytes[offset..].copy_from_slice(tag);
            fs::write(&path, &bytes).unwrap();
            assert!(f.take().is_err(), "{tag:?}");
        }
    }

    #[test]
    fn reject_padded_files_and_changes_to_a_float_wave_header() {
        let f = Fixture::new("wave");
        let path = f.folder.join("synth.wav");
        let valid = fs::read(&path).unwrap();
        for at in [4, 20, 22, 24, 28, 32, 34, 40, 44, 60, 64] {
            let mut bad = valid.clone();
            bad[at] ^= 1;
            fs::write(&path, bad).unwrap();
            assert!(f.take().is_err(), "byte {at}");
        }
        fs::write(&path, [valid.as_slice(), &[0; 4]].concat()).unwrap();
        assert!(f.take().is_err());
    }

    #[test]
    fn replacing_either_file_invalidates_the_selection_even_at_identical_length() {
        let f = Fixture::new("replace");
        for file in ["synth.wav", "manifest.json"] {
            let before = f.take().unwrap();
            let path = f.folder.join(file);
            let spare = f.root.join(file);
            fs::copy(&path, &spare).unwrap();
            fs::rename(spare, path).unwrap();
            assert_ne!(before, f.take().unwrap(), "{file}");
        }
    }

    #[test]
    fn refuse_links_and_folders_outside_the_recorder() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new("links");
        for file in ["synth.wav", "manifest.json"] {
            let path = f.folder.join(file);
            let spare = f.root.join(file);
            fs::hard_link(&path, &spare).unwrap();
            assert!(f.take().is_err(), "hard link {file}");
            fs::remove_file(&path).unwrap();
            symlink(&spare, &path).unwrap();
            assert!(f.take().is_err(), "symlink {file}");
            fs::rename(spare, path).unwrap();
        }
        let nested = f.root.join("nested");
        fs::create_dir(&nested).unwrap();
        let path = nested.join(NAME);
        fs::rename(&f.folder, &path).unwrap();
        assert!(inspect(&f.root, &path).is_err());
        symlink(&path, &f.folder).unwrap();
        assert!(f.take().is_err());
    }
}
