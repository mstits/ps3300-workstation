//! Test fixture for MIDI, audio and settings. [`FakeSynth::demo`] receives the worker's bytes.
//! [`ps3300_audio::model`] renders them into a hub input named [`DEVICE`]. Tests supply their own
//! output devices. The status and recordings identify the source as software.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ps3300_audio::call::{CallDevices, CallOutput, Levels};
use ps3300_audio::hub::{AudioHub, HubInput, Role, Writer};
use ps3300_audio::model::{KEYS, Lfo, Model, PANELS, PanelTone, Wave};
use ps3300_core::cc::panel as pn;
use ps3300_core::codec::{Mg1Waveform, OctaveFootage, SgWaveform, ten_bit_to_bipolar};
use ps3300_core::curves::{self, Curve};
use ps3300_core::hardware::CcTarget;
use ps3300_core::semantic::SemanticPatch;
use ps3300_midi::sysex::ProgramImage;
use ps3300_midi::{DemoEvent, Engine, FakeSynth};

/// The hub input's device name, and so the source a take names.
pub const DEVICE: &str = "Demo synth";
/// The sample rate it plays at.
pub const RATE: u32 = 48_000;
/// How often the sound thread wakes.
const WAKE: Duration = Duration::from_millis(3);
/// Further behind than this, the missed sound is skipped.
const BEHIND: Duration = Duration::from_millis(250);
/// How often the output is looked after.
const OUTPUT_LOOK: Duration = Duration::from_millis(500);

/// A running demo. Dropping it ends its sound; [`Demo::stop`] lets the engine go first.
pub struct Demo {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    input: Arc<HubInput>,
}

impl Demo {
    /// Connect `engine` to a demo synth holding the live patch, and put its sound in `hub` as the
    /// synth input, played out through `devices`. Err, with nothing changed, when the engine
    /// refuses ([`Engine::set_demo`]) or a thread cannot start.
    pub fn start(engine: &Engine, hub: &AudioHub, devices: Arc<CallDevices>) -> Result<Self, String> {
        let image = ProgramImage::from_patch(&engine.live_patch());
        let fake = FakeSynth::demo(image);
        engine.set_demo(Some(fake.clone()))?;
        let stop = Arc::new(AtomicBool::new(false));
        let (input, writer) = HubInput::synthetic(DEVICE, 0, RATE);
        let mut demo = Self { stop: stop.clone(), threads: Vec::new(), input: input.clone() };
        let ended = stop.clone();
        let sound = std::thread::Builder::new().name("ps3300-demo-sound".into()).spawn(move || play(&fake, writer, &ended));
        let played = input.clone();
        let output = std::thread::Builder::new().name("ps3300-demo-output".into()).spawn(move || hear(&played, &devices, &stop));
        for t in [sound, output] {
            match t {
                Ok(t) => demo.threads.push(t),
                Err(e) => {
                    demo.stop(engine);
                    return Err(format!("the demo synth's thread did not start: {e}"));
                }
            }
        }
        hub.insert(Role::Synth, input);
        tracing::info!("demo synth: playing at {RATE} Hz as the synth input");
        Ok(demo)
    }

    /// Let the engine go back to looking for the PS-3300, then end the sound. A refusal (a worker
    /// that has ended) is logged by the engine; the sound ends either way.
    pub fn stop(self, engine: &Engine) {
        if let Err(e) = engine.set_demo(None) {
            tracing::warn!("demo synth: the engine did not let go of it: {e}");
        }
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        self.input.close();
    }
}

/// Render in step with the clock until `stop`.
fn play(fake: &FakeSynth, mut writer: Writer, stop: &AtomicBool) {
    let mut sound = Sound::new(RATE);
    let mut buf = Vec::new();
    let (mut from, mut done) = (Instant::now(), 0u64);
    while !stop.load(Ordering::SeqCst) {
        for e in fake.take_demo() {
            sound.take(e);
        }
        let due = (from.elapsed().as_secs_f64() * f64::from(RATE)) as u64;
        let frames = due.saturating_sub(done);
        if frames > (BEHIND.as_secs_f64() * f64::from(RATE)) as u64 {
            (from, done) = (Instant::now(), 0);
            continue;
        }
        if frames > 0 {
            buf.resize(frames as usize, 0.0);
            sound.model.render(&mut buf);
            writer.push(&buf);
            done = due;
        }
        std::thread::sleep(WAKE);
    }
}

/// Keep `input` playing on the output macOS uses until `stop`.
fn hear(input: &Arc<HubInput>, devices: &CallDevices, stop: &AtomicBool) {
    let mut now: Option<(String, Arc<CallOutput>)> = None;
    let mut said = None;
    while !stop.load(Ordering::SeqCst) {
        let want = (devices.default)();
        let moved = now.as_ref().is_some_and(|(name, out)| want.as_ref() != Some(name) || !out.is_live());
        if moved && let Some((_, out)) = now.take() {
            out.close();
        }
        if now.is_none() {
            let opened = match &want {
                Some(name) => (devices.open)(name, input.clone(), None, Levels::new(0.0, 1.0)).map(|out| (name.clone(), out)),
                None => Err("macOS has no audio output".to_string()),
            };
            match opened {
                Ok((name, out)) => {
                    tracing::info!("demo synth: heard on {name}");
                    now = Some((name, out));
                    said = None;
                }
                Err(e) if said.as_ref() != Some(&e) => {
                    tracing::warn!("demo synth: not heard ({e}); looking again every {} ms", OUTPUT_LOOK.as_millis());
                    said = Some(e);
                }
                Err(_) => {}
            }
        }
        let until = Instant::now() + OUTPUT_LOOK;
        while Instant::now() < until && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if let Some((_, out)) = now {
        out.close();
    }
}

/// The model, played by what the demo's synth is sent.
pub struct Sound {
    pub model: Model,
}

impl Sound {
    pub fn new(rate: u32) -> Self {
        Self { model: Model::new(rate) }
    }

    pub fn take(&mut self, event: DemoEvent) {
        match event {
            DemoEvent::Note { panel, note, velocity: 0 } => self.model.note_off(usize::from(panel), note),
            DemoEvent::Note { panel, note, .. } => self.model.note_on(usize::from(panel), note),
            DemoEvent::AllOff { panel, at_once } => self.model.all_off(usize::from(panel), at_once),
            DemoEvent::Patch(image) => {
                for (p, tone) in tones(&image).into_iter().enumerate() {
                    self.model.set_tone(p, tone);
                }
            }
        }
    }
}

/// A straight line through `points` (knob, value), flat past the ends.
fn between(points: &[(f32, f32)], x: f32) -> f32 {
    let Some(i) = points.iter().position(|p| p.0 >= x) else { return points.last().map_or(0.0, |p| p.1) };
    if i == 0 {
        return points[0].1;
    }
    let ((x0, y0), (x1, y1)) = (points[i - 1], points[i]);
    y0 + (y1 - y0) * (x - x0) / (x1 - x0)
}

fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// SUSTAIN in dB (reference/measured-response.md, Envelope); under the lowest point read, 0.3, a
/// straight line down to silence at 0, which was not measured.
fn sustain(knob: f32) -> f32 {
    const DB: &[(f32, f32)] = &[(0.3, -13.2), (0.5, -5.9), (0.6, -4.0), (0.7, -2.3), (0.8, -0.8), (0.9, 0.0)];
    gain(between(DB, knob)) * (knob / 0.3).min(1.0)
}

/// A mixer channel's level in dB about 0.55 (the same document, Multi-channel mode measurements,
/// with 0.30 from the mixer law); under 0.3 a straight line to silence, which was not measured.
fn volume(knob: f32) -> f32 {
    const DB: &[(f32, f32)] = &[(0.3, -14.0), (0.35, -8.9), (0.45, -3.4), (0.55, 0.0), (0.65, 2.1), (0.75, 3.3), (0.85, 4.0), (0.95, 4.5)];
    gain(between(DB, knob)) * (knob / 0.3).min(1.0)
}

/// RESONANCE INT as a boost in dB (the same document, Resonators).
fn boost(knob: f32) -> f32 {
    between(&[(0.0, 0.0), (0.5, 2.0), (0.6, 2.5), (0.75, 8.8), (0.9, 13.4), (1.0, 15.0)], knob)
}

/// The sound of each panel of a program, in the units the model plays, read through the measured
/// curves. FINE, COARSE and the TEMPERAMENT pots are read at the image's own 10 bits, so a
/// microtuning is heard as it was sent.
pub fn tones(image: &ProgramImage) -> [PanelTone; PANELS] {
    let patch = SemanticPatch::from_hardware(&image.patch());
    std::array::from_fn(|i| {
        let p = &patch.panels[i];
        let target = CcTarget::Panel(i as u8);
        let fine = |cc: u8, range: f32| image.ten_bit(target, cc).map_or(0.0, |v| ten_bit_to_bipolar(v, range));
        let read = |c: &Curve, knob: f32| c.forward(f64::from(knob)).value as f32;
        let octaves = match p.scale {
            OctaveFootage::Ft16 => -2.0,
            OctaveFootage::Ft8 => -1.0,
            OctaveFootage::Ft4 => 0.0,
            OctaveFootage::Ft2 => 1.0,
        };
        let cents = read(&curves::SG_MG1_DEPTH[i], p.sg_mod_mg1);
        let on = |switch: bool, x: f32| if switch { x } else { 0.0 };
        PanelTone {
            wave: match p.sg_waveform {
                SgWaveform::Triangle => Wave::Triangle,
                SgWaveform::Sawtooth => Wave::Saw,
                SgWaveform::Rectangle1 => Wave::Pulse(0.5),
                SgWaveform::Rectangle2 => Wave::Pulse(0.26),
                SgWaveform::Pulse => Wave::Pulse(0.125),
                SgWaveform::Pwm => Wave::Pwm,
            },
            pwm_depth: p.sg_pwm_intensity,
            transpose: 12.0 * octaves + fine(pn::SG_COARSE, 7.0) + fine(pn::SG_FINE, 100.0) / 100.0,
            temperament: std::array::from_fn(|n| read(&curves::TEMPERAMENT_POT, fine(pn::TEMPERAMENT[n], 100.0))),
            cutoff_hz: std::array::from_fn::<f32, KEYS, _>(|k| read(curves::cutoff_on_key(k as u8), p.cutoff)),
            peak: p.peak,
            expand: p.expand,
            attack_s: read(&curves::EM_ATTACK, p.em_attack) / 1000.0,
            decay_s: read(&curves::EM_DECAY, p.em_decay) / 1000.0,
            sustain: sustain(p.em_sustain),
            release_s: read(&curves::EM_RELEASE, p.em_release) / 1000.0,
            reso_hz: [(0, p.reso_1), (1, p.reso_2), (2, p.reso_3)].map(|(b, knob)| read(&curves::RESO[b], knob)),
            reso_db: boost(p.reso_intensity),
            reso_sweep: p.reso_mg2_mod_on,
            mg1: match p.mg1_waveform {
                Mg1Waveform::Triangle => Lfo::Triangle,
                Mg1Waveform::Saw1 => Lfo::SawDown,
                Mg1Waveform::Saw2 => Lfo::SawUp,
                Mg1Waveform::Rectangle => Lfo::Square,
                Mg1Waveform::PinkNoise => Lfo::Pink,
                Mg1Waveform::WhiteNoise => Lfo::White,
            },
            mg1_hz: read(&curves::MG1_RATE, p.mg1_freq),
            mg2_hz: read(&curves::MG2_RATE, p.mg2_freq),
            vibrato_cents: on(p.sg_mod_on && p.sg_mod_mg1 > 0.0, if p.sg_mod_reverse { -cents } else { cents }),
            wah_octaves: on(p.cutoff_mod_on, 4.0 * p.cutoff_mod_mg1),
            // First harmonic 0.10 at 0.2 and 0.38 at 0.5, read on LEFT.
            tremolo: on(p.amp_mod_on, p.amp_mod.powf(1.45)),
            level: on(patch.mixer.channel_on(i), volume(patch.mixer.channel_volume(i))),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::hardware::HardwarePatch;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::EngineConfig;
    use std::path::Path;

    fn until(mut done: impl FnMut() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Devices that play nowhere: no test opens the machine's output.
    fn silent_devices() -> Arc<CallDevices> {
        Arc::new(CallDevices {
            list: Box::new(Vec::new),
            open: Box::new(|_, _, _, _| Err("no output in a test".into())),
            watch: false,
            installed: || false,
            default: || None,
        })
    }

    fn rig() -> (Arc<Engine>, AudioHub, Demo) {
        let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, ..Default::default() });
        let hub = AudioHub::new();
        let demo = Demo::start(&engine, &hub, silent_devices()).expect("starts");
        (engine, hub, demo)
    }

    /// A key played in the window is heard on the hub's synth input, and stops. Seen failing with
    /// the notes not handed over.
    #[test]
    fn a_key_played_is_heard_as_the_synth_input() {
        let (engine, hub, demo) = rig();
        let st = engine.status();
        assert!(st.demo && st.connection.is_connected() && !st.on_hardware());
        assert_eq!(crate::server::status_json(&engine, false)["demo"], true, "an agent is told");
        assert!(until(|| engine.status().mode_detected), "the mode probe reads it as a synth in multi-channel mode");
        assert!(engine.status().layout.multi_channel);
        let heard = hub.input(Role::Synth).expect("a synth input");
        assert_eq!(heard.device, DEVICE);
        assert!(until(|| heard.seconds_buffered() > 0.3));
        assert!(heard.level_dbfs(0.2) < -80.0, "quiet before a key");
        engine.audition(&[60, 64, 67], 100, 400);
        assert!(until(|| heard.level_dbfs(0.1) > -40.0), "the chord sounds");
        assert!(until(|| heard.level_dbfs(0.1) < -80.0), "and ends");
        demo.stop(&engine);
        assert!(!engine.status().demo && !engine.status().connection.is_connected());
        assert!(!heard.is_open());
        engine.shutdown();
    }

    /// A knob moved in the window moves the sound, and the edit buffer read back says the same.
    /// Seen failing with control changes not applied to the demo's edit buffer.
    #[test]
    fn an_edit_reaches_the_sound_and_the_edit_buffer() {
        let image = ProgramImage::from_patch(&HardwarePatch::default());
        let fake = FakeSynth::demo(image);
        let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, ..Default::default() });
        engine.set_demo(Some(fake.clone())).unwrap();
        assert!(until(|| engine.status().mode_detected));
        engine.write(|s| {
            s.set_ccs_live(&[(CcTarget::Panel(1), pn::DLPF_CUTOFF, 30)]);
        });
        assert!(until(|| fake.edit_buffer().is_some_and(|i| i.patch().get(CcTarget::Panel(1), pn::DLPF_CUTOFF) == 30)), "read back");
        let last = fake.take_demo().into_iter().rev().find_map(|e| if let DemoEvent::Patch(i) = e { Some(i) } else { None }).expect("a patch");
        let [left, center, _] = tones(&last);
        let want = curves::cutoff_on_key(60).forward(30.0 / 127.0).value as f32;
        assert!((center.cutoff_hz[60] / want - 1.0).abs() < 0.01, "{} Hz, not {want}", center.cutoff_hz[60]);
        assert!(left.cutoff_hz[60] > want, "LEFT stays open");
        assert!(fake.received().is_empty(), "a demo keeps no log");
        engine.shutdown();
    }

    /// Every factory preset makes a sound on the demo and none runs into the limiter's ceiling on
    /// a chord. Seen failing with the mixer level read as 0.
    #[test]
    fn every_factory_preset_sounds_on_the_demo() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets");
        let library = PresetLibrary::new(dir);
        let (mut heard, mut silent) = (0, Vec::new());
        for p in library.list() {
            let preset = library.load(&p.file).unwrap_or_else(|e| panic!("{}: {e}", p.file));
            let mut sound = Sound::new(RATE);
            sound.take(DemoEvent::Patch(Box::new(ProgramImage::from_patch(&preset.to_hardware()))));
            for panel in 0..3 {
                for note in [48, 60, 67] {
                    sound.take(DemoEvent::Note { panel, note, velocity: 100 });
                }
            }
            let mut x = vec![0.0f32; RATE as usize];
            sound.model.render(&mut x);
            assert!(x.iter().all(|v| v.is_finite() && v.abs() < 0.96), "{}", p.name);
            let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
            if 20.0 * rms.max(1.0e-9).log10() > -50.0 { heard += 1 } else { silent.push(p.name) }
        }
        assert!(heard > 20, "{heard} heard");
        assert!(silent.is_empty(), "silent: {silent:?}");
    }
}
