//! Incoming agent file references. The window can open a file chosen directly by the player.
//! A client may name the app's own recordings and exports, or a folder granted in this window.
//! Replay and character learning can also name a bundled synthetic voice.
use crate::server::Ps3300McpServer;
use ps3300_audio::consent::Source;
use ps3300_core::save_jail::SaveJail;
use serde_json::{Map, Value};
use std::path::{Component, Path, PathBuf};

const REJECTED: &str = "Use a file in the approved input folder. In Settings > Files and assistants > Input folder…, review a dedicated folder and choose Allow input folder for this launch.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    Midi,
    Reference,
    Replay,
    Character,
    Tone,
}

impl Ps3300McpServer {
    /// A second resolution by a reader must accept the input folder and never add save folders.
    pub(crate) fn recording_input_jail(&self, what: &'static str) -> SaveJail {
        let recordings = self.capture_jail_for(what);
        if self.principal().is_window() {
            return recordings;
        }
        let own = recordings.default_root().map(Path::to_path_buf);
        SaveJail::new(what, own, self.hub().agent_input_folder().into_iter().collect()).require_extension("wav")
    }

    pub(crate) fn approve_input_paths(&self, tool: &str, args: &mut Map<String, Value>) -> Result<(), String> {
        if self.principal().is_window() {
            return Ok(());
        }
        let reference = |map: &mut Map<String, Value>| self.input_path(map.get_mut("reference_wav"), Input::Reference);
        let search = |map: &mut Map<String, Value>| -> Result<(), String> {
            for key in ["compare_to_reference", "compare_gesture"] {
                if let Some(inner) = map.get_mut(key).and_then(Value::as_object_mut) {
                    reference(inner)?;
                }
            }
            Ok(())
        };
        match tool {
            "play_midi_file" => self.input_path(args.get_mut("path"), Input::Midi)?,
            "voice_to_patch" | "voice_to_trajectory" | "voice_to_gesture" => {
                self.input_path(args.get_mut("wav"), Input::Reference)?;
                // The app's own texture goes by name. Any other is a second recording.
                let texture = args.get_mut("play_from_a_key").and_then(|k| k.get_mut("texture"));
                self.input_path(texture.filter(|t| **t != ps3300_core::weave::BREATH), Input::Reference)?;
            }
            "replay_voice" => self.input_path(args.get_mut("file"), Input::Replay)?,
            "learn_character" => {
                for key in ["files", "fit"] {
                    if let Some(files) = args.get_mut(key).and_then(Value::as_array_mut) {
                        if files.len() > crate::character_tools::MAX_FILES {
                            return Err(format!("{key}: {} given, at most {} WAV files", files.len(), crate::character_tools::MAX_FILES));
                        }
                        for file in files {
                            self.input_path(Some(file), Input::Character)?;
                        }
                    }
                }
            }
            "set_settings" => {
                if let Some(voice) = args.get_mut("voice").and_then(Value::as_object_mut) {
                    self.input_path(voice.get_mut("sounds_like"), Input::Tone).map_err(|why| format!("{why} Nothing was changed"))?;
                }
            }
            "measure" | "compare_gesture" => reference(args)?,
            "search_patch" => search(args)?,
            "search_chain" => {
                if let Some(legs) = args.get_mut("legs").and_then(Value::as_array_mut) {
                    for leg in legs.iter_mut().filter_map(Value::as_object_mut) {
                        search(leg)?;
                    }
                }
            }
            "start_job" => {
                if let Some(inner) = args.get_mut("arguments").and_then(Value::as_object_mut) {
                    reference(inner)?;
                    search(inner)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn input_path(&self, field: Option<&mut Value>, kind: Input) -> Result<(), String> {
        // Missing or ill-typed parameters are still the tool schema's responsibility.
        let Some(Value::String(text)) = field else { return Ok(()) };
        let name = match kind {
            Input::Tone if text.trim().is_empty() => return Ok(()), // Clear the current tone.
            Input::Replay | Input::Character | Input::Tone => text.trim(),
            _ => text.as_str(),
        };
        let mut request = PathBuf::from(name);
        if request.extension().is_none() && (kind == Input::Character || (kind == Input::Replay && !name.contains(['/', '\\']))) {
            request = PathBuf::from(format!("{name}.wav"));
        }
        let midi = kind == Input::Midi;
        let ext = request.extension().and_then(|s| s.to_str()).unwrap_or("");
        if !(if midi { ext.eq_ignore_ascii_case("mid") || ext.eq_ignore_ascii_case("midi") } else { ext.eq_ignore_ascii_case("wav") })
            || request.components().any(|part| matches!(part, Component::ParentDir))
        {
            return Err(REJECTED.into());
        }

        let app = if midi { self.export_jail() } else { self.capture_jail_for("reference") };
        let own = app.default_root().and_then(|dir| dir.canonicalize().ok());
        let shared = self.hub().agent_input_folder();

        // Check the lexical boundary first. Never stat an arbitrary client-supplied path.
        // Then check the canonical file against that same root, including directory links.
        let inside = |root: &PathBuf| -> Option<PathBuf> {
            let candidate = root.join(&request);
            if !candidate.starts_with(root) {
                return None;
            }
            let path = candidate.canonicalize().ok()?;
            (path.starts_with(root) && path.is_file()).then_some(path)
        };
        let corpus = || crate::policy_tools::corpus_dir()?.canonicalize().ok().as_ref().and_then(inside);
        let recording = || own.as_ref().and_then(inside).or_else(|| shared.as_ref().and_then(inside));
        // Keep the existing name precedence for voice tools. General references resolve
        // relative to the granted folder whenever it is set.
        let path = match kind {
            Input::Replay => corpus().or_else(recording),
            Input::Character => recording().or_else(corpus),
            Input::Tone => recording(),
            _ if request.is_absolute() => recording(),
            _ => shared.as_ref().or(own.as_ref()).and_then(inside),
        }.ok_or(REJECTED)?;
        if !midi {
            let path = crate::server::reference_wav(&path)?;
            let file = std::fs::File::open(&path).map_err(|e| format!("Cannot inspect the input WAV: {e}"))?;
            self.check_wav_source(ps3300_audio::wav::source(file), &path, own.as_deref())?;
        }
        *text = path.into_os_string().into_string().map_err(|_| REJECTED)?;
        Ok(())
    }

    pub(crate) fn check_wav_source(&self, source: Source, path: &Path, own: Option<&Path>) -> Result<(), String> {
        if !self.principal().is_window() && private_take(source, path, own) {
            self.require_saved_mic()?;
        }
        Ok(())
    }
}

/// Whether the WAV at `path` is a private take: one the microphone recorded, wherever it lies, or one
/// among the app's own recordings, `own`, that does not say what it holds.
pub(crate) fn private_take(source: Source, path: &Path, own: Option<&Path>) -> bool {
    source == Source::Microphone || (source.private() && own.is_some_and(|root| path.starts_with(root)))
}
