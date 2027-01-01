//! Pulse: plan two notes that beat against each other at a rate, and hold them. The plan is silent:
//! READ and AGAIN analyze a window of already buffered audio. Only START sounds, through the
//! server's own hold_beating_drone run, and only the character keys move the tuning.
mod hold;
mod reading;
use eframe::egui::{Rect, Ui, Vec2, vec2};
use ps3300_audio::{HubInput, Role};
use ps3300_core::beats::FineResolution;
use ps3300_core::cc::{NOTE_MAX, NOTE_MIN, PITCH_CLASS_NAMES};
use ps3300_core::profile::{PanelCorrection, pair_calibration_in_words};
use ps3300_mcp::beat_tools::{DroneNote, DroneRequest, DroneSnapshot, PULSE_STOPPED, PulseNow, STILL_PLAYS, Side};
use ps3300_mcp::server::MidiMode;
use ps3300_mcp::tuning_character_tools::CharacterNow;
use ps3300_midi::Engine;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::panel_pen::SILK;
use super::stage_parts::{Cap, Lay, Page, Press, Range, SELECTED as AMBER, Turn};

/// The page as it is drawn, and the least it can be shown at: its smallest lettering is 15 there.
pub(super) const PLATE: Vec2 = vec2(830.0, 190.0);
const PANELS: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Evidence {
    data: DroneSnapshot,
    buffer: bool,
    under_run: bool,
    source: &'static str,
    /// A synth, or a stand-in for one, is there to play.
    linked: bool,
    // Only known keys on the unused panel can flag possible interference.
    held: [u128; 3],
    /// The panels a movement or a MIDI file plays on, a movement on all three: START is refused.
    playing: [bool; 3],
}

// The patch, worker's FINE cache, connection and calibration have
// separate locks. Reject differing reads, never claim an atomic hardware read.
fn stable<T: PartialEq>(mut read: impl FnMut() -> T) -> Option<T> {
    let first = read();
    (first == read()).then_some(first)
}

fn include_notes(held: &mut [u128; 3], notes: &[(Option<u8>, u8)]) {
    for &(panel, key) in notes {
        let bit = super::rings::key_bits(&[key]);
        match panel {
            None => held.iter_mut().for_each(|keys| *keys |= bit),
            Some(i @ 0..=2) => held[i as usize] |= bit,
            _ => {}
        }
    }
}

/// `used` is the calibration the drone's own plan reads (`profile::choose_corrections`), so the page
/// and the run plan alike.
fn sample(engine: &Engine, used: &[Option<PanelCorrection>; 3]) -> Option<Evidence> {
    stable(|| {
        let status = engine.status();
        let simulator = status.demo || (!status.midi_enabled && engine.midi_refusal().is_none());
        let linked = status.connection.is_connected();
        let physical = linked && !simulator;
        // A swell can reach zero without the player muting that channel.
        let (mut patch, under_run) = engine.read(|s| (ps3300_core::SemanticPatch::from_hardware(&s.shown_patch()), s.run_going()));
        let session = engine.session_tuning();
        let buffer = linked && engine.has_edit_buffer();
        if buffer {
            for (panel, fine) in patch.panels.iter_mut().zip(engine.sounding_fine_cents()) {
                panel.fine_cents = fine;
            }
        }
        let data = DroneSnapshot {
            patch,
            mode: MidiMode::of(&status),
            corrections: used.map(|c| c.map(|v| v.correction)),
            laws: engine.pot_law().laws(),
        };
        let source = if simulator {
            "Offline"
        } else if physical {
            "Synth"
        } else {
            "Disconnected"
        };
        let mut held = super::rings::own_keys(&status.keyboard_notes_seen.held, status.layout);
        if status.trajectory.is_some() {
            include_notes(&mut held, &status.held_keys);
        }
        if status.midi_playback.is_some() {
            include_notes(&mut held, &status.playback_notes);
        }
        let playing = if status.trajectory.is_some() { [true; 3] } else { engine.playback_panels().unwrap_or_default() };
        (Evidence { data, buffer, source, linked, held, playing, under_run }, status.connection, status.capabilities, session)
    })
    .map(|v| v.0)
}

pub(super) struct Pulse {
    pair: [DroneNote; 2],
    bpm: u16,
    quarters: u8,
    side: Side,
    reading: Option<reading::Reading>,
    copied: Option<std::time::Instant>,
    /// The most SPREAD moves a key, cents.
    amount: f32,
    /// What the server says before each frame: the pulse held, or the last one, the tuning
    /// character, and the calibration in words.
    now: Option<PulseNow>,
    character: Option<CharacterNow>,
    calibration: String,
    uncalibrated: String,
    /// The run this page started, for STOP.
    job: Option<String>,
    /// Why the last START was refused.
    refused: Option<String>,
    /// A setting has been turned since the last pulse ended, so why it ended is no longer news.
    turned: bool,
    /// What a key asked for in this frame.
    ask: Option<hold::Ask>,
    /// A START that waits for what its press has ended.
    starting: Option<Starting>,
    /// A mode or a sentence the person started here plays, which START does not end.
    own_run: bool,
}

/// START was pressed over something an assistant played, and the press has ended that. The pulse
/// starts once it has let go and put its knobs back, [`LET_GO`] after the press at the latest, and
/// not at all when a PANIC comes first.
struct Starting {
    pressed: Instant,
    /// The PANICs sent by then, the press's own among them.
    panics: u64,
}

const LET_GO: Duration = Duration::from_secs(2);

/// CENTER and RIGHT, once a second. The synth's own keyboard plays LEFT, so LEFT is left free.
impl Default for Pulse {
    fn default() -> Self {
        Self {
            pair: [DroneNote { panel: 2, key: NOTE_MIN }, DroneNote { panel: 3, key: NOTE_MIN }],
            bpm: 60,
            quarters: 4,
            side: Side::Sharp,
            reading: None,
            copied: None,
            amount: hold::FIRST_AMOUNT,
            now: None,
            character: None,
            calibration: pair_calibration_in_words([None; 2]),
            uncalibrated: PANELS.join(", "),
            job: None,
            refused: None,
            turned: false,
            ask: None,
            starting: None,
            own_run: false,
        }
    }
}

fn pitch(key: u8) -> String {
    format!("{}{}  ·  {}", PITCH_CLASS_NAMES[usize::from(key % 12)], key / 12 - 1, key)
}

#[allow(clippy::too_many_arguments)]
fn dial(p: &Page<'_>, x: f32, name: &str, value: u16, range: Range, tip: &str, ready: bool, label: impl Fn(u16) -> String) -> u16 {
    p.ink(x, 40.0, 15.0, name);
    let turn = Turn { x, y: 83.0, r: 26.0, says: name, ready, tip };
    let v = p.knob(turn, f32::from(value), range, &[""; 9], |v| label(v as u16)).map_or(value, |v| v as u16);
    p.ink_as(x, 120.0, 17.0, &label(v), AMBER, Lay::Middle);
    v
}

impl Pulse {
    fn target(&self) -> f64 {
        ps3300_core::beats::tempo_to_beat_hz(self.bpm.into(), f64::from(self.quarters) / 4.0)
    }

    fn request(&self) -> DroneRequest<'_> {
        let pulses = f64::from(self.quarters) / 4.0;
        DroneRequest {
            notes: &self.pair,
            side: Some(self.side),
            tempo_bpm: Some(f64::from(self.bpm)),
            throbs_per_beat: Some(pulses),
            // Allow the two required cycles even at slow tempos.
            window_s: Some((2.0 / self.target()).ceil().clamp(4.0, 10.0)),
            resolution: Some(FineResolution::TenBit),
            ..Default::default()
        }
    }

    // Check reported third-panel keys individually with the same planner, never
    // making eligibility of the requested pair depend on playing a third note.
    fn crowding(&self, e: &Evidence) -> Vec<String> {
        let panel = 6 - self.pair[0].panel - self.pair[1].panel;
        let held = e.held[usize::from(panel - 1)];
        (NOTE_MIN..=NOTE_MAX)
            .filter(|key| held & (1u128 << key) != 0)
            .filter_map(|key| {
                let notes = [self.pair[0], self.pair[1], DroneNote { panel, key }];
                e.data.plan(&DroneRequest { notes: &notes, ..self.request() }).ok()
            })
            .flat_map(|plan| plan.crowding)
            .collect()
    }

    pub(super) fn clear_reading(&mut self) {
        self.reading = None;
    }

    /// Why the last START or character was refused, or the last pulse from here ended by itself,
    /// until a setting is turned.
    fn news(&self) -> Option<String> {
        let refused = self.refused.clone().or_else(|| self.character.as_ref()?.refused.clone());
        let ended = || self.now.as_ref().filter(|n| n.from_window && !self.turned)?.ended.clone().filter(|why| why != PULSE_STOPPED);
        refused.or_else(|| ended().map(|why| format!("The pulse stopped: {why}")))
    }

    // Keep the reference fixed. Walk the same panel in ascending order,
    // wrapping at C7 and skipping every interval the drone planner rejects.
    fn next_trim(&self, e: &Evidence) -> Option<u8> {
        let key = self.pair[1].key;
        (key + 1..=NOTE_MAX).chain(NOTE_MIN..key).find(|&candidate| {
            let mut pair = self.pair;
            pair[1].key = candidate;
            e.data.plan(&DroneRequest { notes: &pair, ..self.request() }).is_ok_and(|p| p.headroom_cents() > 0.0)
        })
    }

    fn recipe(&mut self, e: &Evidence, plan: &ps3300_mcp::beat_tools::DronePlan, input: Option<&Arc<HubInput>>) -> String {
        serde_json::json!({
            "pulse_version": 1,
            "input_band": self.reading.as_mut().and_then(|r| r.export(input)),
            "hold_beating_drone": {
                "dry_run": true, "tempo_bpm": self.bpm, "throbs_per_beat": self.quarters as f64 / 4.0,
                "notes": self.pair.map(|n| serde_json::json!({"panel":n.panel,"key":n.key})),
                "window_s": plan.window_s, "resolution": plan.resolution, "side": if self.side == Side::Sharp { "sharp" } else { "flat" }
            },
            "prediction": {
                "hz": plan.predicted_hz(), "reference_hz": plan.predicted_reference_hz(), "band_half_width_hz": plan.band_hz,
                "partials": [plan.coincidence.reference_partial, plan.coincidence.trim_partial],
                "fine_cents": plan.resolution.quantize(plan.start_fine), "headroom_cents": plan.headroom_cents(),
                "model": plan.start_from, "third_panel_warnings": self.crowding(e)
            },
            "sampled": {
                "source": e.source, "mode_reported": e.data.mode.read_from_synth, "multi_channel": e.data.mode.per_panel,
                "buffer_cached": e.buffer, "volumes": "player settings", "policy_active": e.under_run, "patch": e.data.patch, "tuning": e.data.corrections,
                "uses_table": e.data.laws.map(|law| law.is_table())
            }
        })
        .to_string()
    }

    pub(super) fn show(&mut self, ui: &mut Ui, rect: Rect, evidence: Option<Evidence>, input: Option<&Arc<HubInput>>) {
        let size = PLATE;
        let k = (rect.width() / size.x).min(rect.height() / size.y);
        // Keep focus, wheel fractions and value tags separate from Sing's TEMPO.
        let mut local = ui.new_child(eframe::egui::UiBuilder::new().id_salt("pulse").max_rect(rect));
        local.set_clip_rect(rect.intersect(ui.clip_rect()));
        let p = Page::new(&mut local, Rect::from_center_size(rect.center(), size * k), size, 0.80, false);
        let left = |y, text: &str| p.say(10.0, y, 15.0, 442.0, text, SILK, Lay::Left, "");
        let right = |y, px, text: &str, ink| p.say(478.0, y, px, 348.0, text, ink, Lay::Left, "");
        p.pen.rule(463.0, 7.0, 463.0, 183.0);
        p.say(10.0, 14.0, 18.0, 70.0, "PULSE", AMBER, Lay::Left, "Two notes held a little apart beat against each other");
        let running = self.now.clone().filter(|n| n.ended.is_none());
        let free = running.is_none();

        let controls = |s: &Self| (s.pair.map(|n| (n.panel, n.key)), s.bpm, s.quarters, s.side);
        let before = controls(self);
        for (i, name) in ["REFERENCE", "TRIM"].into_iter().enumerate() {
            let x = 62.0 + 108.0 * i as f32;
            let panel = self.pair[i].panel;
            let label = PANELS[usize::from(panel - 1)];
            let says = format!("{name} panel {label}");
            let press = Press::new(label, "Choose the other free panel").key(name).says(&says).ready(free);
            if p.press(x, 160.0, Cap { w: 48.0, h: 18.0, px: 15.0 }, &press).clicked() {
                self.pair[i].panel = 6 - panel - self.pair[1 - i].panel;
            }
            let range = Range { low: NOTE_MIN.into(), high: NOTE_MAX.into(), start: NOTE_MIN.into() };
            self.pair[i].key = dial(&p, x, name, self.pair[i].key.into(), range, "C3 to C7, MIDI 48 to 96", free, |v| pitch(v as u8)) as u8;
        }
        self.bpm = dial(&p, 280.0, "TEMPO", self.bpm, Range { low: 12.0, high: 480.0, start: 60.0 }, "Local tempo in BPM", free, |v| format!("{v} BPM"));
        self.quarters = dial(&p, 395.0, "PULSES / BEAT", self.quarters.into(), Range { low: 1.0, high: 32.0, start: 4.0 }, "Pulses per beat in quarters", free, |v| {
            format!("{:.2}", f32::from(v) / 4.0)
        }) as u8;
        if evidence.as_ref().is_some_and(|e| e.under_run) {
            p.say(84.0, 14.0, 15.0, 370.0, "Holds a rate, not a clock  ·  plan uses volume settings", AMBER, Lay::Left, "A mode can vary live levels. READ hears the whole input");
        } else {
            p.say(84.0, 14.0, 15.0, 370.0, "Holds a rate. It is not locked to a clock or a song", SILK, Lay::Left, "");
        }
        // Rate has no sign. Choosing which partial sits higher changes the
        // proposed tuning, never the evidence from the audio estimator. A held pulse keeps its side.
        if free {
            let label = if self.side == Side::Sharp { "TRIM SHARP" } else { "TRIM FLAT" };
            let hit = p.pen.rect(714.0, 5.0, 824.0, 37.0);
            let side = p.ui.interact(hit, p.ui.make_persistent_id("pulse-side"), eframe::egui::Sense::click());
            p.ivory_cap(hit, &side, true, false, false);
            p.ink_as(769.0, 21.0, 15.0, label, eframe::egui::Color32::BLACK, Lay::Middle);
            p.focus(&side);
            side.widget_info(|| eframe::egui::WidgetInfo::labeled(eframe::egui::Role::Button, true, label));
            if side.on_hover_text("Switch the TRIM partial above or below REFERENCE. A beat reading alone cannot tell the side").clicked() {
                self.side = if self.side == Side::Sharp { Side::Flat } else { Side::Sharp };
                p.ui.ctx().request_repaint();
            }
        }
        if before != controls(self) {
            self.turned = true;
            self.refused = None;
        }
        if before != controls(self) || self.reading.as_ref().is_some_and(|r| Some(&r.evidence) != evidence.as_ref()) {
            self.clear_reading();
            self.copied = None;
        }
        let target = self.target();
        p.say(478.0, 14.0, 15.0, 138.0, &format!("TARGET   {target:.3} Hz"), SILK, Lay::Left, "");
        let planned = evidence.as_ref().filter(|e| e.data.mode.per_panel).map(|e| e.data.plan(&self.request()));
        let why_not = match (&evidence, &planned) {
            (None, _) => Some("The patch or the tuning is changing"),
            (Some(e), _) if !e.linked => Some("Connect the synth first"),
            _ if self.starting.is_some() => Some("It starts as soon as what was playing has let go"),
            _ if self.own_run => Some("A mode or a sentence is playing. Stop it, or press PANIC"),
            (Some(e), _) if self.pair.iter().any(|n| e.playing[usize::from(n.panel - 1)]) => {
                Some("A movement or a MIDI file is playing. Wait for it, or press PANIC")
            }
            (_, None) => Some("Each panel needs its own MIDI channel"),
            (_, Some(Err(_))) => Some("These two notes cannot beat at this rate"),
            (_, Some(Ok(plan))) if plan.headroom_cents() == 0.0 => Some("The FINE knob cannot reach this rate"),
            _ if input.is_none_or(|i| !i.is_open()) => Some("Choose the Synth audio input in Settings first"),
            _ => None,
        };
        self.ask = hold::start_stop(&p, running.as_ref(), why_not);
        if let Some(now) = &running {
            self.clear_reading();
            left(181.0, &format!("{} plays on its own. Notes on one panel cannot be tuned apart", PANELS[3 - now.trim - now.against]));
            hold::show(&p, k, now);
            return;
        }
        if self.reading.is_none() {
            let chosen = hold::characters(&p, self.character.as_ref(), &mut self.amount, &self.uncalibrated);
            self.ask = self.ask.or(chosen);
        }
        let action = |x, text, key, tip, ready| p.press(x, 160.0, Cap { w: 48.0, h: 18.0, px: 15.0 }, &Press::new(text, tip).key(key).ready(ready)).clicked();
        let next = evidence.as_ref().and_then(|e| self.next_trim(e));
        if self.reading.is_none()
            && action(260.0, "NEXT", "next", "Next eligible TRIM key with FINE room. Wraps at C7", next.is_some())
            && let Some(key) = next
        {
            self.pair[1].key = key;
            self.clear_reading();
            self.copied = None;
            p.ui.ctx().request_repaint();
            return;
        }

        let Some(e) = evidence else {
            right(55.0, 19.0, "Patch or tuning is changing", AMBER);
            right(82.0, 15.0, "Waiting for consistent inputs", SILK);
            return;
        };
        let mode = e.data.mode;
        let routing = match (mode.per_panel, mode.read_from_synth) {
            (true, true) => "multi-channel reported",
            (true, false) => "multi-channel assumed",
            (false, true) => "single-channel reported",
            (false, false) => "single-channel assumed",
        };
        let share = format!("{}  ·  notes on one panel cannot be tuned apart", e.source);
        p.say(10.0, 181.0, 15.0, 442.0, &share, SILK, Lay::Left, routing);
        let Some(planned) = planned else {
            right(54.0, 18.0, "Multi-channel MIDI required", AMBER);
            right(83.0, 15.0, "Each panel needs its own note.", SILK);
            return;
        };
        match planned {
            Err(why) => {
                right(55.0, 19.0, "No usable pair at these settings", AMBER);
                hold::wrapped(&p, 70.0, k, 4, &why, SILK);
            }
            Ok(plan) => {
                let copied = self.copied.is_some_and(|at| at.elapsed().as_secs_f32() < 1.5);
                if action(336.0, if copied { "COPIED" } else { "COPY" }, "copy", "Copy plan, dry-run request and any fresh estimate including device name as JSON", true) {
                    p.ui.ctx().copy_text(self.recipe(&e, &plan, input));
                    self.copied = Some(std::time::Instant::now());
                    p.ui.ctx().request_repaint_after(std::time::Duration::from_millis(1550));
                }
                let inspecting = self.reading.is_some();
                if let Some(read) = &self.reading
                    && action(260.0, "AGAIN", "again", "Read the latest buffered window once. Windows can overlap", !read.busy())
                {
                    self.reading = Some(reading::Reading::begin(e.clone(), input, &plan, !self.crowding(&e).is_empty()));
                    self.copied = None;
                }
                let tip = if inspecting {
                    "Return to the silent calculation"
                } else {
                    "Analyze the last window from the existing synth input once. No device is opened"
                };
                if action(412.0, if inspecting { "PLAN" } else { "READ" }, "read", tip, true) {
                    self.copied = None;
                    self.reading = (!inspecting).then(|| reading::Reading::begin(e.clone(), input, &plan, !self.crowding(&e).is_empty()));
                }
                if let Some(reading) = &mut self.reading {
                    reading.show(&p, input, &plan);
                    return;
                }
                right(54.0, 26.0, &format!("{:.3} Hz   predicted", plan.predicted_hz()), AMBER);
                let c = plan.coincidence;
                right(
                    80.0,
                    15.0,
                    &format!(
                        "Partials {} : {}    ·    {:.1} Hz    ·    {:.0} s window",
                        c.reference_partial,
                        c.trim_partial,
                        plan.predicted_reference_hz(),
                        plan.window_s
                    ),
                    SILK,
                );
                let fine = format!("FINE {:+.1} cents   ·   {:.1} cents headroom", plan.resolution.quantize(plan.start_fine), plan.headroom_cents());
                let steps = if e.buffer { "10-bit, read from the synth" } else { "10-bit assumed, not read from the synth" };
                p.say(478.0, 99.0, 15.0, 348.0, &fine, SILK, Lay::Left, steps);
                if let Some(why) = self.news() {
                    hold::wrapped(&p, 109.0, k, 2, &why, AMBER);
                    return;
                }
                right(118.0, 15.0, &self.calibration, SILK);
                let warnings = self.crowding(&e);
                if plan.headroom_cents() == 0.0 {
                    right(137.0, 15.0, if warnings.is_empty() { "FINE limit · target may be out of reach" } else { "FINE limit · possible crowding" }, AMBER);
                } else if warnings.is_empty() {
                    right(137.0, 15.0, "Only this pair was checked", SILK);
                } else {
                    let panel = PANELS[usize::from(5 - self.pair[0].panel - self.pair[1].panel)];
                    right(137.0, 15.0, &format!("Possible crowding  ·  {panel} has a partial in the band"), AMBER);
                }
            }
        }
    }
}

impl super::Ps3300App {
    /// The page with the pulse and the tuning as the server has them now, and then what its keys
    /// asked for. The run is the server's: leaving the page leaves it sounding.
    pub(super) fn pulse_view(&mut self, pulse: &mut Pulse, ui: &mut Ui, rect: Rect) {
        let (status, session, at) = (self.engine.status(), self.engine.session_tuning(), self.clock());
        let used = self.rings.corrections(status.capabilities.as_ref(), session, at, || super::window_corrections(&self.engine, self.lab.profiles.as_ref()));
        let server = self.guard_server.clone();
        pulse.now = server.as_ref().and_then(|s| s.pulse_now());
        pulse.character = server.as_ref().map(|s| s.character_now());
        pulse.calibration = pair_calibration_in_words(pulse.pair.map(|n| used[usize::from(n.panel - 1)].as_ref()));
        pulse.uncalibrated = (0..3).filter(|&i| used[i].is_none()).map(|i| PANELS[i]).collect::<Vec<_>>().join(", ");
        pulse.own_run = self.engine.policy_status().is_some_and(|run| run.from_window);
        pulse.show(ui, rect, sample(&self.engine, &used), self.hub.input(Role::Synth).as_ref());
        if pulse.ask.is_none() && pulse.starting.is_none() {
            return;
        }
        let (Some(server), Some(runtime)) = (server, self.recorder.runtime_handle()) else {
            (pulse.ask, pulse.starting) = (None, None);
            pulse.refused = Some("This window has nothing to play through".into());
            return;
        };
        let mut start = false;
        match pulse.ask.take() {
            Some(hold::Ask::Stop) => {
                if let Some(id) = &pulse.job {
                    server.stop_window_pulse(id);
                }
            }
            Some(hold::Ask::Start) => {
                let before = self.engine.panic_count();
                self.take_control("Pulse");
                let panics = self.engine.panic_count();
                pulse.turned = false;
                pulse.refused = None;
                // A press that ended nothing has nothing to wait for.
                start = panics == before;
                pulse.starting = (!start).then(|| Starting { pressed: Instant::now(), panics });
            }
            Some(hold::Ask::Character(character)) => {
                self.take_control("Tuning character");
                pulse.refused = None;
                server.choose_character(&runtime, character);
            }
            None => {}
        }
        if let Some(Starting { pressed, panics }) = pulse.starting {
            if self.engine.panic_count() != panics {
                pulse.starting = None;
            } else if pressed.elapsed() > LET_GO {
                tracing::warn!("the pulse was not started: what played before it had not let go within {} s", LET_GO.as_secs());
                pulse.starting = None;
                pulse.refused = Some(STILL_PLAYS.into());
            } else if server.synth_is_free().is_ok() {
                pulse.starting = None;
                start = true;
            }
        }
        if start {
            let _inside = runtime.enter();
            let started = server.start_window_pulse(&pulse.request());
            pulse.refused = started.as_ref().err().cloned();
            pulse.job = started.ok();
        }
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
pub(super) fn examples() -> Vec<(Pulse, Option<Evidence>, &'static str)> {
    use ps3300_core::pot_law::PotLaw;
    use ps3300_mcp::tuning_character_tools::{OLD_CALIBRATION, no_calibration};
    let mut e = Evidence {
        data: DroneSnapshot {
            patch: Default::default(),
            mode: MidiMode { per_panel: true, read_from_synth: false },
            corrections: [None; 3],
            laws: [PotLaw::Curve; 3],
        },
        buffer: false,
        under_run: false,
        source: "Disconnected",
        linked: false,
        held: [0; 3],
        playing: [false; 3],
    };
    let mut interval = Pulse::default();
    interval.pair[1].key += 1;
    let running = PulseNow {
        from_window: true,
        target_hz: 1.0,
        predicted_hz: 1.021,
        reading: Some((1.003, 0.94)),
        locked: true,
        calibration: "Saved calibration, 10 days old".into(),
        trim: 2,
        against: 1,
        pair_cents: Some(-5.9),
        earlier: Some((1_790_000_000, -3.8)),
        on_for_min: Some(100.0),
        ..Default::default()
    };
    let key_down = PulseNow { reading: None, holding: Some("a CENTER key sounds near the pulse".into()), ..running.clone() };
    let clean_again = PulseNow { settling: true, holding: Some("44% sure, needs 70%".into()), ..running.clone() };
    // The longest the server ends one with.
    let over = PulseNow { ended: Some("a MIDI file started playing. CENTER's FINE knob is back where it was".into()), ..running.clone() };
    let ready = CharacterNow { character: ps3300_core::tuning_character::TuningCharacter::Natural, busy: false, waits: None, refused: None };
    let refused = |why: &str| Pulse { character: Some(CharacterNow { refused: Some(why.into()), ..ready.clone() }), ..Default::default() };
    let with = |now: &PulseNow| Pulse { now: Some(now.clone()), character: Some(ready.clone()), uncalibrated: String::new(), ..Default::default() };
    let mut cases = vec![
        (Pulse::default(), Some(e.clone()), "predicted"),
        (interval, Some(e.clone()), "no partial"),
        (Pulse { bpm: 480, quarters: 32, ..Default::default() }, Some(e.clone()), "outside"),
        (Pulse::default(), None, "Waiting for consistent inputs"),
        (with(&running), Some(e.clone()), "measured"),
        (with(&key_down), Some(e.clone()), "Not adjusting: a CENTER key"),
        // A FINE on its way can leave the patch unread for a frame, and STOP stays.
        (with(&clean_again), None, "Not adjusting yet"),
        (with(&over), Some(e.clone()), "FINE knob is back where it was"),
        (refused(&no_calibration(1)), Some(e.clone()), "calibration of CENTER"),
        (refused(OLD_CALIBRATION), Some(e.clone()), "newer than the pot"),
        (refused("A movement or a MIDI file is playing. Wait for it, or press PANIC. Nothing was changed"), Some(e.clone()), "press PANIC"),
        (refused("A mode or a sentence is playing. Stop it, or press PANIC. Nothing was changed"), Some(e.clone()), "Stop it, or press PANIC"),
    ];
    e.source = "Synth";
    e.linked = true;
    e.buffer = true;
    e.held[0] = 1 << 48;
    e.data.corrections = [Some(Default::default()); 3];
    cases.push((Pulse::default(), Some(e.clone()), "Possible crowding  ·  LEFT has a partial"));
    e.data.patch.mixer.ch2_on = false;
    cases.push((Pulse::default(), Some(e.clone()), "off in the mixer"));
    e.data.mode = MidiMode { per_panel: false, read_from_synth: true };
    cases.push((Pulse::default(), Some(e), "Multi-channel MIDI required"));
    cases
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Ps3300App, stage_view::View};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use ps3300_audio::{AudioHub, Role};
    use ps3300_core::{
        pot_law::{InUse, PotLaw},
        preset::PresetLibrary,
        scala::TuningCorrection,
    };
    use ps3300_mcp::{Ps3300McpServer, jobs::Jobs, session_tools::Sessions};
    use ps3300_midi::{Claimant, EngineConfig, FakeSynth};
    use std::{sync::Arc, time::Duration};

    /// The volumes count as the player set them and a pitch as it sounds. Seen failing with the page
    /// reading the player's own sound: a FINE the run had moved was left out of the plan.
    #[test]
    fn a_plan_tracks_the_players_volume_during_a_run() {
        use ps3300_core::{
            CcTarget::{Mixer, Panel},
            cc::{mixer::CH1_VOLUME, panel::SG_FINE},
        };
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        assert!(engine.shutdown());
        let turn = |v| engine.write(|s| {
            s.set_cc_live(Mixer, CH1_VOLUME, v);
            s.set_by_hand(Mixer, CH1_VOLUME);
        });
        let sample = |engine| super::sample(engine, &[None; 3]);
        turn(80);
        let before = sample(&engine).unwrap();
        assert!(!before.under_run);
        let run = engine.arm_restore();
        let dip = || engine.write_restorable(run, &[(Mixer, CH1_VOLUME, 0)], &[]).unwrap();
        dip();
        let plan = sample(&engine).unwrap();
        assert!(plan.under_run);
        assert_eq!(engine.live_patch().get(Mixer, CH1_VOLUME), 0);
        assert_eq!(plan.data.patch, before.data.patch);
        turn(55);
        dip();
        let edited = sample(&engine).unwrap();
        assert_ne!(edited.data.patch, before.data.patch);
        engine.write_restorable(run, &[(Panel(0), SG_FINE, 100)], &[]).unwrap();
        assert_ne!(sample(&engine).unwrap().data.patch.panels[0], edited.data.patch.panels[0]);
        engine.finish_restore(run).unwrap();
        assert_eq!(engine.live_patch().get(Mixer, CH1_VOLUME), 55);
        assert_eq!(sample(&engine).unwrap().data.patch, edited.data.patch);
    }

    #[test]
    fn both_sides_plan_opposite_offsets_and_copy_the_choice() {
        let (mut pulse, evidence, _) = examples().remove(0);
        let e = evidence.unwrap();
        for side in [Side::Sharp, Side::Flat] {
            pulse.side = side;
            let plan = e.data.plan(&pulse.request()).unwrap();
            assert_eq!(plan.start_fine > 0.0, side == Side::Sharp);
            let hz = plan.predicted_reference_hz();
            let offset = hz * (2f64.powf(plan.start_fine / 1200.0) - 1.0);
            assert!((offset.abs() - 1.0).abs() < 0.02, "{offset}");
            let json: serde_json::Value = serde_json::from_str(&pulse.recipe(&e, &plan, None)).unwrap();
            let request: ps3300_mcp::beat_tools::HoldBeatingDroneParams = serde_json::from_value(json["hold_beating_drone"].clone()).unwrap();
            assert_eq!(request.side, Some(side));
            assert_eq!(request.dry_run, Some(true));
        }
    }

    #[test]
    fn intervals_wrap_and_recipe_reopens_as_a_dry_run() {
        let (mut pulse, e, _) = examples().remove(0);
        let e = e.unwrap();
        let mut visited = Vec::new();
        loop {
            let plan = e.data.plan(&pulse.request()).unwrap();
            let json: serde_json::Value = serde_json::from_str(&pulse.recipe(&e, &plan, None)).unwrap();
            let request: ps3300_mcp::beat_tools::HoldBeatingDroneParams = serde_json::from_value(json["hold_beating_drone"].clone()).unwrap();
            assert_eq!(request.dry_run, Some(true));
            assert_eq!(request.notes[1].key, pulse.pair[1].key);
            assert_eq!(request.window_s, Some(plan.window_s));
            assert_eq!(request.resolution, Some(FineResolution::TenBit));
            assert_eq!(request.tempo_bpm, Some(60.0));
            assert_eq!(json["sampled"]["source"], "Disconnected");
            assert!(plan.headroom_cents() > 0.0);
            visited.push(pulse.pair[1].key);
            pulse.pair[1].key = pulse.next_trim(&e).unwrap();
            if pulse.pair[1].key == NOTE_MIN {
                break;
            }
            assert!(pulse.pair[1].key > *visited.last().unwrap());
        }
        assert!(visited.contains(&60) && !visited.contains(&49));
    }

    #[test]
    fn changing_evidence_never_blends_plans() {
        let a = DroneSnapshot {
            patch: Default::default(),
            mode: MidiMode { per_panel: true, read_from_synth: false },
            corrections: [None; 3],
            laws: [PotLaw::Curve; 3],
        };
        let pulse = Pulse::default();
        let request = pulse.request();
        assert_eq!(a.plan(&request).unwrap().start_from, "knobs");
        for panel in [None, Some(0), Some(1)] {
            let mut e = Evidence { data: a, buffer: false, under_run: false, source: "Offline", linked: false, held: [0; 3], playing: [false; 3] };
            include_notes(&mut e.held, &[(panel, 48)]);
            assert_eq!(pulse.crowding(&e).iter().any(|w| w.contains("panel 1")), panel != Some(1));
        }
        let mut b = a;
        b.corrections = [Some(TuningCorrection::default()); 3];
        b.corrections[2].as_mut().unwrap().fine_cents = 3.0;
        let corrected = b.plan(&request).unwrap();
        assert_eq!(corrected.start_from, "calibration");
        assert!((corrected.start_fine - a.plan(&request).unwrap().start_fine - 3.0).abs() < 0.01);
        let mut muted = a;
        muted.patch.mixer.ch2_on = false;
        let mut single = a;
        single.mode.per_panel = false;
        for other in [b, muted, single] {
            let mut reads = [a, other].into_iter();
            assert!(stable(|| reads.next().unwrap()).is_none());
            assert_eq!(stable(|| other), Some(other));
        }
        assert!(muted.plan(&request).is_err());
        assert!(single.plan(&request).is_err());
        let slow = Pulse { bpm: 12, ..pulse };
        assert_eq!(a.plan(&slow.request()).unwrap().window_s, 10.0);
    }

    /// The window open on the Pulse page over a stand-in synth, its pages on the window's own session
    /// as the app gives it to them, and its job table shared with the test.
    struct Rig {
        h: Harness<'static, Ps3300App>,
        engine: Arc<Engine>,
        fake: FakeSynth,
        jobs: Jobs,
        writer: ps3300_audio::hub::Writer,
    }

    impl Drop for Rig {
        /// The pulse holds for 20 minutes, so a test that fails has to end it.
        fn drop(&mut self) {
            let _ = self.engine.panic_confirmed(Duration::from_secs(2));
            self.engine.shutdown();
        }
    }

    impl Rig {
        fn new(tag: &str) -> Self {
            let fake = FakeSynth::new();
            fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), pot_law: InUse::CURVE, ..Default::default() });
            fake.set_edit_buffer(ps3300_midi::ProgramImage::from_patch(&engine.live_patch()));
            engine.device_inquiry();
            engine.request_current_dump();
            let hub = Arc::new(AudioHub::new());
            let (input, mut writer) = HubInput::synthetic("Synthetic synth", 1, 8000);
            writer.push(&[0.0; 80]);
            hub.insert(Role::Synth, input);
            let jobs = Jobs::default();
            let (e, audio, shared, folder) = (engine.clone(), hub, jobs.clone(), ps3300_core::test_dir::fresh(&format!("pulse-{tag}")));
            let h = Harness::builder().with_size((1024.0, 660.0)).with_pixels_per_point(1.0).build_eframe(move |cc| {
                let library = PresetLibrary::new(folder);
                let server = Ps3300McpServer::with_hub(None, e.clone(), library.clone(), audio.clone()).with_jobs(shared);
                let mut app = Ps3300App::new(None, cc, e, library, 0, true).with_stage_server(server.window_session()).with_changes(server.window_session());
                app.test_open_stage(audio);
                app
            });
            let mut r = Self { h, engine, fake, jobs, writer };
            let e = r.engine.clone();
            r.until("the synth's sound is read", |_| e.has_edit_buffer() && e.status().capabilities.is_some());
            for label in ["SET UP", "SET UP MODE", "DISPLAY PULSE", "SET UP"] {
                r.press(label);
            }
            r
        }

        /// Frame after frame until `f`. The input keeps running, in silence: the run waits for a
        /// first beat and says so.
        fn until(&mut self, what: &str, f: impl Fn(&Harness<'_, Ps3300App>) -> bool) {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                self.writer.push(&[0.0; 80]);
                self.h.run_steps(1);
                if f(&self.h) {
                    return;
                }
                assert!(Instant::now() < end, "{what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn press(&mut self, label: &str) {
            self.h.get_by_label(label).click();
            self.h.run_steps(3);
        }
    }

    /// The channels struck so far, in order.
    fn struck(fake: &FakeSynth) -> Vec<u8> {
        fake.received().iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[2] > 0).map(|m| m[0] & 0x0F).collect()
    }

    fn greyed(h: &Harness<'_, Ps3300App>, label: &str) -> bool {
        h.get_by_label(label).accesskit_node().is_disabled()
    }

    /// START strikes the pair once, on CENTER and RIGHT, and holds it. STOP lets it go and the FINE
    /// it moved is back. SPREAD moves the pots and NATURAL puts them back, and neither is the
    /// assistant's change. The window closing ends the pulse the same way. Seen failing with START's
    /// key given nothing to ask for, with the window closing without `close_drones`: RIGHT stayed 26
    /// cents sharp, with START not greyed under a movement, and with the page on an agent's session:
    /// SPREAD was the assistant's change, in its undo step too.
    #[test]
    fn start_holds_the_pair_and_stop_puts_the_sound_back() {
        let mut r = Rig::new("start");
        let (engine, fake) = (r.engine.clone(), r.fake.clone());
        let (patch, fine) = (engine.live_patch(), engine.sounding_fine_cents());
        r.press("START PULSE");
        r.until("the pair sounds", |h| struck(&fake).len() == 2 && h.query_by_label("STOP PULSE").is_some());
        assert_eq!(struck(&fake), [1, 2], "CENTER and RIGHT, LEFT left free");
        r.until("it listens", |h| h.query_by_label("Listening").is_some());
        r.until("FINE goes to the plan's start", |_| (engine.sounding_fine_cents()[2] - fine[2]).abs() > 5.0);
        r.press("STOP PULSE");
        r.until("it is let go", |h| engine.status().audition.is_none() && h.query_by_label("START PULSE").is_some());
        r.until("FINE is back", |_| engine.sounding_fine_cents() == fine && engine.live_patch() == patch);
        assert_eq!(struck(&fake).len(), 2, "struck once each");

        // START and the tuning keys are greyed while a movement plays. This one holds LEFT's CUTOFF
        // where it is.
        let cutoff = engine.read(|s| s.semantic()).panels[0].cutoff;
        let still = serde_json::json!({"name": "still", "duration_ms": 20_000, "keyframes": [{"time_norm": 1.0, "patch_target": {"panel_1": {"cutoff": cutoff}}}]});
        engine.play_trajectory(&serde_json::from_value(still).unwrap()).unwrap();
        r.until("START and SPREAD wait for the movement", |h| greyed(h, "START PULSE") && greyed(h, "SPREAD"));
        engine.stop_trajectory();
        r.until("they are ready again", |h| !greyed(h, "START PULSE") && !greyed(h, "SPREAD"));

        for (key, back) in [("SPREAD", false), ("NATURAL", true)] {
            r.press(key);
            r.until(key, |_| (engine.live_patch() == patch) == back);
            let (assistants, step) = engine.read(|s| (s.assistants_change().map(str::to_owned), s.history.recent_labels(1)));
            assert_eq!((assistants, step), (None, vec![format!("Tuning: {}{}", &key[..1], key[1..].to_lowercase())]));
            assert!(engine.read(|s| r.h.state().changes.desk().way_back(s).is_none()), "{key} is the person's own change");
        }

        // The window closes over a held pulse. The engine stops after it, and the FINE is back.
        r.press("START PULSE");
        r.until("FINE is trimmed again", |_| (engine.sounding_fine_cents()[2] - fine[2]).abs() > 5.0);
        eframe::App::on_exit(r.h.state_mut(), None);
        assert!(!engine.worker_status().alive);
        assert_eq!(engine.sounding_fine_cents(), fine, "FINE went back before the engine stopped");
    }

    /// START over an assistant's run takes one press: the press ends the run, which puts its knobs
    /// back a moment later, and then the pulse starts. The page never speaks of jobs. A PANIC pressed
    /// before that is the last word, and no pulse follows it. Seen failing with START asked once, in
    /// the frame of its press, as it was, and with the PANIC not looked at: a pulse followed it.
    #[test]
    fn start_over_an_assistants_run_takes_one_press() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_time().build().unwrap();
        let mut r = Rig::new("over");
        let (engine, fake, jobs) = (r.engine.clone(), r.fake.clone(), r.jobs.clone());
        for panic in [true, false] {
            let who = Claimant { id: 71, label: "An assistant".into() };
            engine.claim_control(&who, true, Duration::from_secs(60)).unwrap();
            let (e, work, before) = (engine.clone(), engine.begin_work(&who), engine.panic_count());
            // A policy's runner sees the PANIC at its next tick, and its restore takes a while.
            let run = async move {
                let _work = work;
                while e.panic_count() == before {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                tokio::time::sleep(Duration::from_millis(400)).await;
                Ok(rmcp::model::CallToolResult::success(vec![]))
            };
            let inside = rt.enter();
            jobs.start("run_policy", &who.label, Duration::from_secs(60), Box::pin(run)).unwrap();
            drop(inside);
            r.press("START PULSE");
            assert!(jobs.running().is_some() && greyed(&r.h, "START PULSE"), "it waits for the run to let go");
            if panic {
                engine.stop_and_panic();
                r.until("the run is over", |_| jobs.running().is_none());
                for _ in 0..30 {
                    r.until("a frame", |_| true);
                }
                assert_eq!(struck(&fake), [0u8; 0], "a PANIC is not followed by a pulse");
                continue;
            }
            let pressed = Instant::now();
            r.until("the pulse is held", |h| {
                assert!(h.query_by_label_contains("one job").is_none() && h.query_by_label_contains(STILL_PLAYS).is_none());
                h.query_by_label("STOP PULSE").is_some()
            });
            assert!(pressed.elapsed() < LET_GO, "{:?}", pressed.elapsed());
            r.until("the pair sounds", |_| struck(&fake) == [1, 2]);
        }
    }

    /// While a mode or a sentence of the person's own plays, START and the four tuning keys are grey
    /// and say what to press. An assistant's run holds only the tuning keys back: START ends that one.
    /// Seen failing with the run left out of what greys the tuning keys, and out of what greys START.
    #[test]
    fn a_run_holds_the_keys_back_and_says_what_to_press() {
        let mut r = Rig::new("run");
        let engine = r.engine.clone();
        for from_window in [true, false] {
            let run = engine.arm_restore();
            engine.set_policy_status(Some(run_status(from_window)));
            let tuning = ["NATURAL", "SPREAD", "SPREAD AMOUNT"];
            r.until("the tuning keys wait", |h| tuning.iter().all(|k| greyed(h, k)));
            assert_eq!(greyed(&r.h, "START PULSE"), from_window);
            engine.set_policy_status(None);
            engine.finish_restore(run).unwrap();
            r.until("they are ready again", |h| tuning.iter().all(|k| !greyed(h, k)) && !greyed(h, "START PULSE"));
        }
    }

    fn run_status(from_window: bool) -> ps3300_midi::PolicyStatus {
        ps3300_midi::PolicyStatus {
            name: "weird".into(),
            guard_job: None,
            started_ms: 0,
            duration_ms: None,
            pipeline_median_ms: None,
            pipeline_p95_ms: None,
            latency_samples: 0,
            estimate_voice_to_synth_ms: None,
            ccs_sent: 0,
            from_window,
            echo: None,
            sing_key_found: None,
            sing_beat: None,
            voice_trim_db: None,
            voice_over_gate_db: None,
            voice_spread: None,
            keys_wait_for_voice: false,
            panels_off: None,
            phrase: None,
        }
    }

    #[test]
    fn stage_preserves_existing_work() {
        exercise_stage(None);
        exercise_stage(Some(FakeSynth::new()));
    }

    // An empty timed batch goes through the command queue without sending a
    // byte. Its acknowledgement precedes the scheduler flush, so also wait
    // for the worker to enter a later grid tick before inspecting the wire.
    // Later spaced or budgeted output may still be pending.
    fn wait_past_command_tick(engine: &Engine, linked: bool) {
        let timeout = Duration::from_secs(3);
        let result = engine.send_channel_messages(&[]).unwrap().recv_timeout(timeout).unwrap();
        if linked {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err(), "no synth connected");
        }
        let tick = engine.grid_tick().unwrap();
        let until = std::time::Instant::now() + timeout;
        while engine.grid_tick().is_none_or(|next| next <= tick) {
            assert!(std::time::Instant::now() < until, "worker did not finish the tick");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn exercise_stage(fake: Option<FakeSynth>) {
        // Same job table as Stage. In-process data only, no listener, settings
        // home, real transport, device opener or saved session directory.
        let engine = Engine::start(EngineConfig {
            midi_enabled: false,
            port_override: None,
            midi_lock: Default::default(),
            layout: Default::default(),
            adopt_edit_buffer: false,
            fake_synth: fake.clone(),
            pot_law: InUse::CURVE,
        });
        let hub = Arc::new(AudioHub::new());
        let jobs = Jobs::default();
        let shared = jobs.clone();
        let e = engine.clone();
        let audio = hub.clone();
        let mut h = Harness::builder().with_size((1024.0, 660.0)).with_pixels_per_point(1.0).build_eframe(move |cc| {
            let root = std::env::temp_dir().join(format!(
                "pulse-empty-{}-{}",
                std::process::id(),
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
            ));
            assert!(!root.exists());
            let library = PresetLibrary::new(root.join("presets"));
            let sessions = Sessions::default().with_root(root.join("sessions")).with_opener(Arc::new(|_, _| panic!("unexpected audio open")));
            let state = Ps3300McpServer::with_hub(None, e.clone(), library.clone(), audio.clone()).with_sessions(sessions).with_jobs(shared);
            let mut app = Ps3300App::new(None, cc, e, library, 0, true).with_stage_server(state.new_session());
            app.test_open_stage(audio);
            app
        });
        h.run_steps(3);
        let who = Claimant { id: 71, label: "Already working".into() };
        engine.claim_control(&who, true, Duration::from_secs(60)).unwrap();
        let work = engine.begin_work(&who);
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let entered = rt.enter();
        let (started, ready) = tokio::sync::oneshot::channel();
        let id = jobs
            .start(
                "existing",
                &who.label,
                Duration::from_secs(60),
                Box::pin(async move {
                    let _work = work;
                    started.send(()).unwrap();
                    std::future::pending().await
                }),
            )
            .unwrap();
        drop(entered);
        rt.block_on(ready).unwrap();
        // The patch leaves over several ticks, each to its budget. It is out once a tick sends nothing.
        let sent = || {
            let (messages, lost) = engine.send_log().messages_from(0);
            messages.len() as u64 + lost
        };
        let until = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let before = sent();
            wait_past_command_tick(&engine, fake.is_some());
            if before > 0 && sent() == before {
                break;
            }
            assert!(std::time::Instant::now() < until, "the patch is still leaving after {} messages", sent());
        }
        let received = fake.as_ref().map(FakeSynth::received);
        let patch = engine.live_patch();
        let panics = engine.panic_count();
        let (prior, lost) = engine.send_log().messages_from(0);
        let cursor = prior.len() as u64 + lost;
        let quiet = || {
            let (new, lost) = engine.send_log().messages_from(cursor);
            new.is_empty() && lost == 0
        };
        let check = || {
            wait_past_command_tick(&engine, fake.is_some());
            rt.block_on(tokio::task::yield_now());
            assert_eq!(fake.as_ref().map(FakeSynth::received), received);
            assert_eq!(jobs.running_owned_by(&who.label), Some((id.clone(), "existing".into())));
            assert_eq!(jobs.get(&id).unwrap()["state"], "running");
            assert_eq!(jobs.list().len(), 1);
            let lease = engine.control_status().lease.unwrap();
            assert_eq!((lease.holder_id, lease.explicit), (who.id, true));
            assert_eq!(engine.live_patch(), patch);
            assert_eq!(engine.panic_count(), panics);
            assert!(quiet(), "unexpected message or log overflow");
            assert!(engine.status().audition.is_none());
            assert!(hub.input(Role::Synth).is_none() && hub.input(Role::Mic).is_none());
        };
        let click = |h: &mut Harness<'_, Ps3300App>, label: &str| {
            h.get_by_label(label).click();
            h.run_steps(3);
            check();
        };
        click(&mut h, "SET UP");
        click(&mut h, "SET UP MODE");
        click(&mut h, "DISPLAY RINGS");
        h.get_by_label("DISPLAY RINGS").focus();
        h.run_steps(3);
        assert!(h.get_by_label("DISPLAY RINGS").is_focused());
        click(&mut h, "DISPLAY PULSE");
        click(&mut h, "SET UP");
        assert_eq!(h.state().stage_page.view(), View::Pulse);
        click(&mut h, "READ");
        h.get_by_label("No synth input · see Settings");
        click(&mut h, "PLAN");
        h.get_by_label("REFERENCE").focus();
        h.run_steps(3);
        assert!(h.get_by_label("REFERENCE").is_focused());
        h.key_press(eframe::egui::Key::ArrowUp);
        h.run_steps(3);
        check();
        h.get_by_label("TARGET   1.000 Hz");
        h.get_by_label("TRIM").focus();
        h.run_steps(2);
        h.get_by_label("No calibration, knob positions only");
        h.get_by_label("PULSES / BEAT").focus();
        h.run_steps(2);
        assert!(h.get_by_label("PULSES / BEAT").is_focused());
        h.key_press(eframe::egui::Key::ArrowUp);
        h.run_steps(3);
        h.get_by_label("TARGET   1.500 Hz");
        check();
        click(&mut h, "REFERENCE panel CENTER");
        h.get_by_label("REFERENCE panel LEFT");
        h.run_steps(8);
        check();
        click(&mut h, "SET UP");
        click(&mut h, "DISPLAY FACE");
        click(&mut h, "SET UP");
        assert_eq!(h.state().stage_page.view(), View::Face);
        check();
        if let Some(fake) = &fake {
            // Positive control after the isolation interval, only on the stand-in.
            let msg = [0x80, 48, 0];
            engine.send_channel_messages(&[msg]).unwrap().recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
            wait_past_command_tick(&engine, true);
            assert_eq!(fake.received().last().unwrap(), &msg);
            assert!(!quiet());
            let (new, lost) = engine.send_log().messages_from(cursor);
            assert_eq!((new.len(), lost), (1, 0));
        }
        assert!(engine.shutdown());
    }
}
