//! render_take: a saved take drawn and analysed again, on its own router (`take_router`),
//! joined to the main one in `server.rs`. It gives what the take templates give
//! (`ps3300://takes/{id}/spectrogram.png` and `analysis.json`) as a tool result, and keeps both
//! as files beside the take.
//!
//! It plays nothing and changes nothing on the synth, so it does not pass `admit`. The take is
//! read only through the recordings jail's read side (`SaveJail::resolve_existing`: the whole path
//! resolved, links and `..` included, refused unless it lands under a root). The two files are
//! written only under recordings/, the jail's default root, through a jail with no other root.

use std::path::{Path, PathBuf};

use ps3300_core::save_jail::{self, SaveJail};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::resources;
use crate::server::{Ps3300McpServer, fail, ok};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderTakeParams {
    /// The take: its id as ps3300://takes lists it (the WAV's path under recordings/ without .wav, e.g.
    /// "voice/voice-1"), or a path ending in .wav, relative to recordings/ or absolute under it or under a directory
    /// listed in PS3300_SAVE_DIRS. A link or a ".." that leads out of those is refused, and so is a name that is both
    /// an id and a .wav path of two different files.
    pub take: String,
    /// true (default) writes <id>.spectrogram.png and <id>.analysis.json beside the take under recordings/, replacing
    /// files of those names; a take outside recordings/ gets them under recordings/renders/ by its file name. false
    /// returns both and writes nothing.
    #[serde(default)]
    pub save: Option<bool>,
    /// The pitch a key held through the take sounds at, as a MIDI note, not the key pressed: at 8' a key sounds
    /// an octave under it (key 48 sounds at 36), at 16' two. Given, the analysis gains held_pitch: that pitch read
    /// from all its harmonics at once, so resonators moving with a vowel do not read as pitch, with its median and
    /// its wobble (median 0.3 s peak to peak), cents.
    #[serde(default)]
    pub held_midi: Option<f32>,
    /// With held_midi, the spans to read it over, [start_s, end_s] each, at most 64. Omit for the whole take.
    #[serde(default)]
    pub spans: Option<Vec<[f32; 2]>>,
}

/// held_pitch for render_take: the held note at `midi` over each span of `spans`, or the whole
/// of `x` at `sr`.
fn held_pitch_of(x: &[f32], sr: u32, midi: f32, spans: Option<&[[f32; 2]]>) -> Value {
    let hz = 440.0 * 2f32.powf((midi - 69.0) / 12.0);
    let whole = [[0.0, x.len() as f32 / sr as f32]];
    let spans = spans.unwrap_or(&whole);
    let read: Vec<Value> = spans
        .iter()
        .map(|&[a, b]| {
            let h = ps3300_audio::held_pitch::held_pitch(x, sr, hz, a, b);
            json!({ "start_s": a, "end_s": b, "frames": h.frames, "voiced_frames": h.voiced_frames, "median_cents": h.median_cents, "wobble_cents": h.wobble_cents })
        })
        .collect();
    json!({ "midi": midi, "hz": hz, "spans": read })
}

/// The WAV `take` names, as an id or a .wav path, through the read side of `jail`. An id is read
/// as the take URIs read it, so a listed id ending in .wav (the file a.wav.wav) reaches its file.
/// A name that is both an id and a path to two different files is refused.
pub(crate) fn resolve_take(jail: &SaveJail, take: &str) -> Result<PathBuf, String> {
    let t = take.trim();
    if t.is_empty() || t.contains('\0') || t.ends_with('/') {
        return Err(format!("take {take:?} names no file"));
    }
    let by_id = resources::take_file(jail, t);
    if !Path::new(t).extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
        return by_id;
    }
    let by_path = jail.resolve_existing(t).map_err(|e| e.0);
    match (by_id, by_path) {
        (Ok(id), Ok(path)) if id != path => Err(format!(
            "take {t:?} is ambiguous: as an id it names {}, as a path {}. Give the path of the one to read",
            id.display(),
            path.display()
        )),
        (Ok(found), _) | (Err(_), Ok(found)) => Ok(found),
        (Err(_), Err(e)) => Err(e),
    }
}

impl Ps3300McpServer {
    /// Validate saved inputs before cache lookup and on session replay. Check them
    /// again in the handlers so internal callers have the same read boundary.
    pub(crate) fn approve_tool_inputs(&self, tool: &str, args: &mut serde_json::Map<String, Value>) -> Result<(), String> {
        self.approve_input_paths(tool, args)?;
        if !matches!(tool, "render_take" | "listen") || self.principal().is_window() {
            return Ok(());
        }
        let jail = self.recording_input_jail("take");
        let check = |value: Option<&Value>| -> Result<(), String> {
            if let Some(take) = value.and_then(Value::as_str) {
                let path = resolve_take(&jail, take)?;
                self.grant_for_take(&path)?;
            }
            Ok(())
        };
        if tool == "render_take" {
            return check(args.get("take"));
        }
        for side in ["sound", "before"] {
            check(args.get(side).and_then(|v| v.get("take")))?;
        }
        if let Some(repeats) = args.get("repeats").and_then(Value::as_array) {
            if repeats.len() > crate::listen_tools::MAX_REPEATS {
                return Err(format!("repeats: {} given, at most {}", repeats.len(), crate::listen_tools::MAX_REPEATS));
            }
            for repeat in repeats {
                check(Some(repeat))?;
            }
        }
        Ok(())
    }

    pub(crate) fn grant_for_take(&self, path: &Path) -> Result<Option<ps3300_audio::consent::Grant>, String> {
        ps3300_audio::wav::file_source(path).private()
            .then(|| self.hub().agent_read_mic.require("reading a saved take")).transpose()
    }
}

/// The id of the take at `path` (canonical) when it lies under `root`: its path there without
/// .wav. `None` for a take under another root.
fn take_id(path: &Path, root: Option<&Path>) -> Option<String> {
    let root = root?.canonicalize().ok()?;
    let rel = path.strip_prefix(&root).ok()?;
    Some(rel.with_extension("").to_string_lossy().replace('\\', "/"))
}

/// What render_take made of one take.
struct Rendered {
    png: Vec<u8>,
    analysis: Value,
    written: Option<(PathBuf, PathBuf)>,
}

/// Analyse and draw the take at `path`, and with `save` write both under `root` as `stem`
/// through `write`; `held` (a held key as a MIDI note, and the spans to read it over) adds
/// held_pitch to the analysis. An error says what was written before it. Blocking: it reads and
/// analyses the WAV and writes files.
fn render_held(path: &Path, label: &str, root: Option<&Path>, stem: &str, save: bool, write: impl Fn(&Path, &[u8]) -> std::io::Result<()>, held: Option<(f32, Option<Vec<[f32; 2]>>)>) -> Result<Rendered, String> {
    let nothing = |e: String| format!("{e}. Nothing was written.");
    let bytes = std::fs::metadata(path).map(|m| m.len()).map_err(|e| nothing(format!("{}: {e}", path.display())))?;
    let (x, sr, v) = crate::voice_tools::analyse_saved(path).map_err(nothing)?;
    let png = crate::voice_tools::picture_png(&x, sr, Some(&v), &[]).map_err(nothing)?;
    let mut analysis = resources::take_analysis(label, path, bytes, &x, sr, &v);
    if let Some((midi, spans)) = held {
        analysis["held_pitch"] = held_pitch_of(&x, sr, midi, spans.as_deref());
    }
    let written = if save {
        let out = |ext: &'static str, name: String| {
            SaveJail::new("render_take", root.map(Path::to_path_buf), Vec::new()).require_extension(ext).resolve(&name).map_err(|e| nothing(e.0))
        };
        let png_path = out("png", format!("{stem}.spectrogram.png"))?;
        let json_path = out("json", format!("{stem}.analysis.json"))?;
        write(&png_path, &png).map_err(|e| nothing(format!("{}: {e}", png_path.display())))?;
        let text = serde_json::to_string_pretty(&analysis).unwrap_or_default() + "\n";
        write(&json_path, text.as_bytes())
            .map_err(|e| format!("{}: {e}. {} was written; the analysis JSON was not.", json_path.display(), png_path.display()))?;
        Some((png_path, json_path))
    } else {
        None
    };
    Ok(Rendered { png, analysis, written })
}

#[tool_router(router = take_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    #[tool(
        description = "Draw and analyse a saved take again: the spectrogram capture_voice draws (f0 white, F1 cyan, F2 \
            green, over the take's first 60 s) as an image block, and the analysis ps3300://takes/{id}/analysis.json \
            gives (notes with onset and release, vibrato, keys, formants, centroid, tilt, peak level). take is an id \
            from ps3300://takes or a .wav path; it is read only through the recordings jail. With save true (default) \
            the PNG and the JSON are written beside the take. held_midi adds held_pitch: a held key's pitch from all \
            its harmonics, and its wobble per span. Plays nothing and needs no control.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    async fn render_take(&self, params: Parameters<RenderTakeParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("render_take");
        let p = params.0;
        let jail = self.recording_input_jail("take");
        let path = match resolve_take(&jail, &p.take) {
            Ok(path) => path,
            Err(e) => return fail(format!("{e}. Nothing was read or written.")),
        };
        let root = jail.default_root().map(Path::to_path_buf);
        let id = take_id(&path, root.as_deref());
        let stem = match &id {
            Some(id) => id.clone(),
            None => format!("renders/{}", path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()),
        };
        let label = id.clone().unwrap_or_else(|| path.display().to_string());
        let save = p.save.unwrap_or(true);
        if let Some(m) = p.held_midi
            && !(0.0..=127.0).contains(&m)
        {
            return fail(format!("held_midi: {m} is not a MIDI note, 0 to 127. Nothing was read or written."));
        }
        if let Some(spans) = &p.spans {
            if p.held_midi.is_none() {
                return fail("spans: give held_midi too; spans say where to read the held note. Nothing was read or written.");
            }
            if spans.len() > 64 {
                return fail(format!("spans: {} given, at most 64. Nothing was read or written.", spans.len()));
            }
            if let Some(&[a, b]) = spans.iter().find(|&&[a, b]| !(a.is_finite() && b.is_finite() && 0.0 <= a && a < b)) {
                return fail(format!("spans: [{a}, {b}] is not a span, start_s 0 or more and under end_s. Nothing was read or written."));
            }
        }
        let grant = match self.grant_for_take(&path) {
            Ok(g) => g,
            Err(e) => return fail(e),
        };
        let held = p.held_midi.map(|m| (m, p.spans));
        let (at, label_in) = (path.clone(), label.clone());
        let rendered = match tokio::task::spawn_blocking(move || {
            let write = |out: &Path, bytes: &[u8]| {
                save_jail::write_replacing_if(out, bytes, || {
                    if let Some(g) = &grant {
                        g.check().map_err(std::io::Error::other)?;
                    }
                    Ok(())
                })
            };
            let rendered = render_held(&at, &label_in, root.as_deref(), &stem, save, write, held)?;
            if let Some(g) = grant {
                g.check()?;
            }
            Ok::<_, String>(rendered)
        }).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => return fail(e),
            Err(e) => return fail(format!("render task failed: {e}")),
        };
        let shown = |p: &Path| p.display().to_string();
        let mut out = json!({
            "take": label,
            "path": shown(&path),
            "saved": rendered.written.is_some(),
            "spectrogram_png": rendered.written.as_ref().map(|(png, _)| shown(png)),
            "analysis_json": rendered.written.as_ref().map(|(_, j)| shown(j)),
            "analysis": rendered.analysis,
        });
        if let Some(id) = &id {
            out["resources"] = json!(resources::TAKE_FILES.iter().map(|(f, _)| resources::take_uri(id, f)).collect::<Vec<_>>());
        }
        let mut r = ok(out)?;
        use base64::Engine as _;
        r.content.push(ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(&rendered.png), "image/png"));
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig};

    fn server_on(dir: &Path) -> Ps3300McpServer {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let hub = std::sync::Arc::new(ps3300_audio::AudioHub::new());
        hub.agent_read_mic.set_from_window(true);
        Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.join("presets")), hub)
            .with_capture_jail(SaveJail::new("capture_last", Some(dir.join("recordings")), vec![]).require_extension("wav"))
    }

    fn fresh(tag: &str) -> PathBuf {
        let dir = ps3300_core::test_dir::fresh(&format!("render-{tag}"));
        std::fs::create_dir_all(dir.join("recordings/eval")).unwrap();
        dir
    }

    fn args(v: Value) -> Parameters<RenderTakeParams> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    fn json_of(r: &CallToolResult) -> Value {
        serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap()
    }

    /// A take by id: the image block is a PNG, the analysis reads the fixture's note, and the two
    /// files land beside the take under recordings/, the JSON equal to the result's analysis.
    #[tokio::test]
    async fn a_take_by_id_is_drawn_analysed_and_kept_beside_it() {
        let dir = fresh("id");
        let wav = ps3300_audio::fixtures::path("saw_c3.wav");
        std::fs::copy(&wav, dir.join("recordings/eval/saw_c3.wav")).unwrap();
        let s = server_on(&dir);
        let r = s.render_take(args(json!({"take": "eval/saw_c3"}))).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        let v = json_of(&r);
        assert_eq!(v["analysis"]["voice"]["median_note"], "C3", "{v:#}");
        let img = r.content[1].as_image().expect("an image block");
        use base64::Engine as _;
        assert!(base64::engine::general_purpose::STANDARD.decode(&img.data).unwrap().starts_with(b"\x89PNG"));
        let rec = dir.join("recordings").canonicalize().unwrap();
        let png = PathBuf::from(v["spectrogram_png"].as_str().unwrap());
        let json_path = PathBuf::from(v["analysis_json"].as_str().unwrap());
        assert_eq!(png, rec.join("eval/saw_c3.spectrogram.png"));
        assert_eq!(json_path, rec.join("eval/saw_c3.analysis.json"));
        assert!(std::fs::read(&png).unwrap().starts_with(b"\x89PNG"));
        let kept: Value = serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
        assert_eq!(kept, v["analysis"]);
        assert_eq!(v["resources"][0], "ps3300://takes/eval%2Fsaw_c3/audio.wav");

        // save false writes nothing.
        std::fs::remove_file(&png).unwrap();
        let v = json_of(&s.render_take(args(json!({"take": "eval/saw_c3.wav", "save": false}))).await.unwrap());
        assert_eq!((v["saved"].as_bool(), v["spectrogram_png"].is_null()), (Some(false), true));
        assert!(!png.exists());
        s.engine().shutdown();
    }

    /// A take outside the jail, by a ".." id or a link out of recordings/, is refused before
    /// anything is read or written; a take under a second root is rendered into recordings/renders/.
    #[tokio::test]
    async fn takes_outside_the_jail_are_refused_and_outputs_stay_under_recordings() {
        let dir = fresh("jail");
        let wav = ps3300_audio::fixtures::path("saw_c3.wav");
        std::fs::copy(&wav, dir.join("secret.wav")).unwrap();
        let s = server_on(&dir);
        let r = s.render_take(args(json!({"take": "../secret"}))).await.unwrap();
        assert_eq!(r.is_error, Some(true));
        assert!(r.content[0].as_text().unwrap().text.contains("outside the allowed directories"), "{r:?}");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("secret.wav"), dir.join("recordings/link.wav")).unwrap();
            let r = s.render_take(args(json!({"take": "link"}))).await.unwrap();
            assert_eq!(r.is_error, Some(true), "a link out of recordings/ is refused");
        }
        assert!(!dir.join("secret.spectrogram.png").exists() && !dir.join("recordings/link.spectrogram.png").exists());
        s.engine().shutdown();

        // A second root: the take is read there, its renders written under recordings/renders/.
        let other = dir.join("elsewhere");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::copy(&wav, other.join("outside.wav")).unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let hub = std::sync::Arc::new(ps3300_audio::AudioHub::new());
        hub.agent_read_mic.set_from_window(true);
        let s = Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.join("presets")), hub)
            .with_capture_jail(SaveJail::new("capture_last", Some(dir.join("recordings")), vec![other.clone()]).require_extension("wav"));
        let outside = json!({"take": other.join("outside.wav").display().to_string()});
        let denied = s.render_take(args(outside.clone())).await.unwrap();
        assert_eq!(denied.is_error, Some(true), "a save folder cannot grant read access");
        s.hub().set_agent_input_from_window(Some(&other)).unwrap();
        let v = json_of(&s.render_take(args(outside)).await.unwrap());
        let rec = dir.join("recordings").canonicalize().unwrap();
        assert_eq!(PathBuf::from(v["spectrogram_png"].as_str().unwrap()), rec.join("renders/outside.spectrogram.png"), "{v:#}");
        assert!(!other.join("outside.spectrogram.png").exists(), "nothing is written beside a take outside recordings/");
        assert!(v.get("resources").is_none(), "no take id outside recordings/");
        s.engine().shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// held_midi on the C3 sawtooth fixture reads the held note within 5 cents and straight, once
    /// for the whole take and once per span given; spans without held_midi, and a span that ends
    /// before it starts, are refused before anything is read. Seen failing with render_take
    /// leaving held out of the render: the analysis had no held_pitch.
    #[tokio::test]
    async fn a_held_key_is_read_from_its_harmonics_over_each_span() {
        let dir = fresh("held");
        std::fs::copy(ps3300_audio::fixtures::path("saw_c3.wav"), dir.join("recordings/held.wav")).unwrap();
        let s = server_on(&dir);
        let v = json_of(&s.render_take(args(json!({"take": "held", "save": false, "held_midi": 48}))).await.unwrap());
        let whole = &v["analysis"]["held_pitch"]["spans"][0];
        assert!(whole["median_cents"].as_f64().unwrap().abs() < 5.0, "{v:#}");
        assert!(whole["wobble_cents"].as_f64().unwrap() < 5.0, "{v:#}");
        let v = json_of(&s.render_take(args(json!({"take": "held", "save": false, "held_midi": 48, "spans": [[0.5, 1.5], [1.5, 2.5]]}))).await.unwrap());
        assert_eq!(v["analysis"]["held_pitch"]["spans"].as_array().unwrap().len(), 2, "{v:#}");
        let r = s.render_take(args(json!({"take": "held", "save": false, "spans": [[0.5, 1.5]]}))).await.unwrap();
        assert!(r.is_error == Some(true) && r.content[0].as_text().unwrap().text.contains("give held_midi too"), "{r:?}");
        let r = s.render_take(args(json!({"take": "held", "save": false, "held_midi": 48, "spans": [[2.0, 1.0]]}))).await.unwrap();
        assert!(r.is_error == Some(true) && r.content[0].as_text().unwrap().text.contains("is not a span"), "{r:?}");
        s.engine().shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When the analysis JSON cannot be written after the spectrogram was, the error says the
    /// spectrogram was written, and where.
    #[test]
    fn a_failed_analysis_write_says_the_spectrogram_was_written() {
        let dir = fresh("half");
        let take = dir.join("recordings/eval/half.wav");
        std::fs::copy(ps3300_audio::fixtures::path("saw_c3.wav"), &take).unwrap();
        let root = dir.join("recordings");
        let json_fails = |p: &Path, b: &[u8]| {
            if p.extension().is_some_and(|x| x == "json") { Err(std::io::Error::other("disk full")) } else { save_jail::write_replacing(p, b) }
        };
        let e = render_held(&take, "eval/half", Some(&root), "eval/half", true, json_fails, None).err().expect("the JSON write failed");
        let png = root.canonicalize().unwrap().join("eval/half.spectrogram.png");
        assert!(png.is_file());
        assert!(!e.contains("Nothing was written"), "{e}");
        assert!(e.contains("disk full") && e.contains(&format!("{} was written", png.display())), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every id ps3300://takes lists reaches its own file, through the take URIs and through
    /// render_take: a.wav.wav is listed as a.wav, x.WAV as x. A name that is both a listed id
    /// and a .wav path to another file is refused as ambiguous.
    #[test]
    fn a_take_is_found_by_the_id_the_index_lists() {
        let dir = fresh("ids");
        let root = dir.join("recordings");
        let jail = SaveJail::new("take", Some(root.clone()), vec![]).require_extension("wav");
        for name in ["a.wav.wav", "x.WAV"] {
            std::fs::write(root.join(name), b"RIFF").unwrap();
        }
        let listed = resources::takes(&jail);
        let mut ids: Vec<&str> = listed["takes"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["a.wav", "x"]);
        for (id, file) in [("a.wav", "a.wav.wav"), ("x", "x.WAV")] {
            let by_tool = resolve_take(&jail, id).unwrap_or_else(|e| panic!("render_take {id}: {e}"));
            let by_uri = resources::take_path(&jail, id).unwrap_or_else(|e| panic!("take URI {id}: {e}"));
            for p in [by_tool, by_uri] {
                assert_eq!(p.file_name().unwrap(), file, "{id}");
            }
        }
        std::fs::write(root.join("a.wav"), b"RIFF").unwrap();
        let e = resolve_take(&jail, "a.wav").unwrap_err();
        assert!(e.contains("a.wav.wav") && e.contains("ambiguous"), "{e}");
        assert_eq!(resolve_take(&jail, "a").unwrap().file_name().unwrap(), "a.wav");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
