//! Pick the physical keys for a WAV comparison. No tuning writes.
use super::*;
use crate::app::activity::note_name;
use ps3300_core::{
    cc::{NOTE_MAX, NOTE_MIN},
    codec::{cc_to_ten_bit, ten_bit_to_bipolar},
    pot_law::{InUse, PotLaw},
    profile::{ProfileStore, SessionTuning},
    scala::{TuningCorrection, pot_sounds},
};
use ps3300_midi::sysex::ProgramImage;

#[derive(Clone, PartialEq)]
struct Tuning {
    scale: OctaveFootage,
    coarse: u16,
    fine: u16,
    pots: [u16; 12],
}

impl Tuning {
    fn read(live: &HardwarePatch, image: Option<&ProgramImage>) -> [Self; 3] {
        let hardware = image.map(ProgramImage::patch);
        let patch = hardware.as_ref().unwrap_or(live);
        let base = SemanticPatch::from_hardware(patch);
        std::array::from_fn(|i| {
            let target = CcTarget::Panel(i as u8);
            let raw = |cc| image.and_then(|p| p.ten_bit(target, cc))
                .unwrap_or_else(|| cc_to_ten_bit(patch.get(target, cc)));
            Self {
                scale: base.panels[i].scale,
                coarse: raw(pn::SG_COARSE),
                fine: raw(pn::SG_FINE),
                pots: pn::TEMPERAMENT.map(raw),
            }
        })
    }

    /// Cents from each physical key to its estimated pitch. COARSE does
    /// not change which of the twelve generators the key plays.
    fn sounding(&self, law: PotLaw, correction: Option<TuningCorrection>) -> Sounding {
        let correction = correction.filter(|c| c.readable_under(law));
        let pots = std::array::from_fn(|k| {
            let sent = ten_bit_to_bipolar(self.pots[k], 100.);
            pot_sounds(law, sent, k, correction.as_ref())
        });
        let correction = correction.map_or(0., |c| f64::from(c.fine_cents));
        Sounding { pots, correction, common: self.common_cents(correction) }
    }

    fn common_cents(&self, correction: f64) -> f64 {
        let footage = ps3300_mcp::measure::footage_semitones(self.scale);
        let coarse = ten_bit_to_bipolar(self.coarse, 7.);
        let fine = ten_bit_to_bipolar(self.fine, 100.);
        100. * (f64::from(footage) + f64::from(coarse)) + f64::from(fine) - correction
    }
}

#[derive(Clone)]
struct Sounding {
    pots: [f64; 12],
    correction: f64,
    common: f64,
}

impl Sounding {
    // The measured law and temperament pots stay fixed throughout a preview.
    fn with_tuning(&self, tuning: &Tuning) -> Self {
        Self { common: tuning.common_cents(self.correction), ..*self }
    }

    fn nearest(&self, target: u8) -> Option<Key> {
        (NOTE_MIN..=NOTE_MAX)
            .map(|midi| Key {
                midi,
                cents: (f64::from(midi) - f64::from(target)) * 100.
                    + (self.common + self.pots[usize::from(midi % 12)]),
            })
            .min_by(|a, b| a.cents.abs().total_cmp(&b.cents.abs()))
            .filter(|key| key.cents.abs() <= 50.)
    }
}

#[derive(Clone, Copy)]
struct Key {
    midi: u8,
    cents: f64,
}

impl Key {
    fn hz(self, target: u8) -> f64 {
        440. * 2f64.powf((f64::from(target) - 69. + self.cents / 100.) / 12.)
    }
}

#[derive(Clone)]
pub(super) struct Plan {
    tuning: [Tuning; 3],
    sounding: [Sounding; 3],
    session: [Option<SessionTuning>; 3],
    target: u8,
    keys: [Option<Key>; 3],
    alternative: Option<u8>,
}

impl Plan {
    pub(super) fn new(live: &HardwarePatch, image: Option<&ProgramImage>) -> Self {
        Self::build(Tuning::read(live, image), InUse::CURVE.laws(), [None; 3], [None; 3])
    }

    #[cfg(test)]
    pub(super) fn archived(image: &ProgramImage, law: InUse) -> Self {
        Self::build(Tuning::read(&image.patch(), Some(image)), law.laws(), [None; 3], [None; 3])
    }

    /// Read the unit profile only when the player requests a review.
    pub(super) fn review(live: &HardwarePatch, engine: &Engine, profiles: Option<&ProfileStore>) -> Self {
        let session = engine.session_tuning();
        let corrections = window_corrections(engine, profiles);
        Self::build(
            Tuning::read(live, engine.image_on_synth().as_ref()),
            engine.pot_law().laws(),
            corrections.map(|p| p.map(|c| c.correction)),
            session,
        )
    }

    fn build(
        tuning: [Tuning; 3],
        laws: [PotLaw; 3],
        corrections: [Option<TuningCorrection>; 3],
        session: [Option<SessionTuning>; 3],
    ) -> Self {
        let sounding = std::array::from_fn(|i| tuning[i].sounding(laws[i], corrections[i]));
        let keys = sounding.each_ref().map(|t| t.nearest(NOTE_MIN));
        let alternative = if keys.iter().any(Option::is_none) {
            (NOTE_MIN + 1..=NOTE_MAX).find(|&note| sounding.iter().all(|p| p.nearest(note).is_some()))
        } else {
            None
        };
        Self { tuning, sounding, session, target: NOTE_MIN, keys, alternative }
    }

    pub(super) fn current_on(&self, live: &HardwarePatch, engine: &Engine) -> bool {
        engine.program_change_pending().is_none()
            && self.session == engine.session_tuning()
            && self.current(live, engine.image_on_synth().as_ref())
    }

    pub(super) fn current(&self, live: &HardwarePatch, image: Option<&ProgramImage>) -> bool {
        // A queued edit can leave the worker image unchanged. Check the
        // editor's CC readings (including equivalent SCALE positions) before
        // comparing the reviewed tuning at the worker's full resolution.
        if let Some(image) = image {
            for i in 0..3 {
                let panel = CcTarget::Panel(i);
                if ![pn::SG_SCALE, pn::SG_COARSE, pn::SG_FINE]
                    .into_iter()
                    .chain(pn::TEMPERAMENT)
                    .all(|cc| image.holds(panel, cc, live.get(panel, cc)))
                {
                    return false;
                }
            }
        }
        self.tuning == Tuning::read(live, image)
    }

    pub(super) fn key(&self, i: usize) -> Result<u8, String> {
        self.keys[i].map(|k| k.midi).ok_or_else(|| {
            format!("{} cannot reach {} within 50 cents with this tuning.", UNITS[i], note_name(self.target))
        })
    }

    pub(super) fn hz(&self, i: usize) -> Option<f64> {
        self.keys[i].map(|k| k.hz(self.target))
    }

    pub(super) fn use_alternative(&mut self) {
        if let Some(note) = self.alternative.take() {
            self.target = note;
            self.keys = self.sounding.each_ref().map(|p| p.nearest(note));
        }
    }

    /// Changing the target discards any cached personal comparison.
    pub(super) fn show(&mut self, ui: &mut Ui, comparison: Option<&evolution::Comparison>) -> bool {
        if let Some(note) = self.alternative {
            let changed = ui.button(format!("Use {} on all three", note_name(note))).clicked();
            ui.label("Choose a higher shared pitch for this review. No tuning changes or sound.");
            if changed {
                self.use_alternative();
            }
            return changed;
        }
        if self.keys.iter().all(Option::is_some) {
            let rows = |ui: &mut Ui| {
                for (i, (name, key)) in UNITS.iter().zip(self.keys).enumerate() {
                    let Some(key) = key else { continue };
                    let drift = if key.cents.abs() < 0.5 { String::new() } else { format!(" {:+.0}c", key.cents) };
                    ui.colored_label(PANEL_COLORS[i], format!("{name} {} ({}){drift}", key.midi, note_name(key.midi)));
                    if let Some(summary) = comparison {
                        ui.label(summary.panel_label(i));
                        ui.end_row();
                    }
                }
            };
            if comparison.is_some() {
                ui.label(format!("Shared note · {}    B · Resonator targets by key", note_name(self.target)));
                egui::Grid::new("find-survey-keys").num_columns(2).show(ui, rows);
            } else {
                ui.label(format!("Shared note · {}    MIDI keys for each panel", note_name(self.target)));
                ui.horizontal_wrapped(rows);
            }
            ui.small("Estimates include fine tuning and temperament. Modulation and drift can shift the pitch.");
        }
        false
    }
}

/// Optional hand adjustments for a future C3 review. Nothing here
/// is passed to the motion generator or the editor.
#[derive(Debug, PartialEq)]
pub(super) struct Suggestion {
    pub key: u8,
    pub scale: Option<(OctaveFootage, OctaveFootage)>,
    pub fine: Option<u8>,
    pub cents: f64,
}

#[derive(Debug, PartialEq)]
pub(super) enum Block {
    FineResolution,
    OtherTuning,
}

impl Plan {
    pub(super) fn reaches_c3(&self, i: usize) -> bool {
        self.sounding[i].nearest(NOTE_MIN).is_some()
    }

    /// Look for the survey's physical key in the same pitch model that will
    /// choose the keys on the next review. A different FINE setting can
    /// make a neighbouring, unequally tempered oscillator win instead.
    pub(super) fn suggestion(&self, i: usize, profile: &individual::Profile, reach_only: bool) -> Result<Suggestion, Block> {
        let original = &self.tuning[i];
        let mut tuning = original.clone();
        let reference = profile.reference_key(i);
        tuning.scale = match reference {
            48 => OctaveFootage::Ft4,
            72 => OctaveFootage::Ft16,
            _ => return Err(Block::OtherTuning),
        };
        let scale = (tuning.scale != original.scale).then_some((original.scale, tuning.scale));
        if reach_only {
            // No resonator change on this panel. It only needs to be
            // able to play C3 for the other two to participate.
            let key = self.sounding[i].with_tuning(&tuning).nearest(NOTE_MIN).ok_or(Block::OtherTuning)?;
            return Ok(Suggestion { key: key.midi, scale, fine: None, cents: key.cents });
        }
        let estimate = |tuning: &Tuning| {
            let key = self.sounding[i].with_tuning(tuning).nearest(NOTE_MIN)?;
            if key.midi != reference { return None; }
            let cents = profile.pitch_difference(i, key.hz(NOTE_MIN))?;
            (cents.abs() <= individual::SURVEY_CENTS).then_some(cents)
        };
        if let Some(cents) = estimate(&tuning) {
            return Ok(Suggestion { key: reference, scale, fine: None, cents });
        }
        // An ordinary arrow edit and its undo cannot restore a low bit.
        if cc_to_ten_bit(ps3300_core::codec::ten_bit_to_cc(tuning.fine)) != tuning.fine {
            return Err(Block::FineResolution);
        }
        (0..=127).filter_map(|cc| {
            tuning.fine = cc_to_ten_bit(cc);
            estimate(&tuning).map(|cents| Suggestion { key: reference, scale, fine: Some(cc), cents })
        }).min_by(|a, b| a.cents.abs().total_cmp(&b.cents.abs())).ok_or(Block::OtherTuning)
    }
}

#[test]
fn survey_tuning_matches_a_new_review_including_low_bits_and_the_played_oscillator() {
    use ps3300_core::codec::{Codec, ParamValue};
    let mut report = individual::motion_report();
    // RIGHT had a different octave and a slightly sharp measured C3.
    report["panels"][2]["reference"] = 72.into();
    for row in report["panels"][2]["keys"].as_array_mut().unwrap() {
        row["hz"] = (row["hz"].as_f64().unwrap() / 4.).into();
    }
    report["panels"][2]["keys"][24]["hz"] = (440_f64 * 2f64.powf((48. - 69. + 0.155) / 12.)).into();
    report["panels"][2]["keys"][24]["cents"] = 15.5.into();
    let profile: individual::Profile = serde_json::from_value(report).unwrap();
    let target = CcTarget::Panel(2);
    let mut live = HardwarePatch::default();
    live.set(target, pn::SG_SCALE, 85);
    let original = ProgramImage::from_patch(&live);
    let mut image = original.clone();
    let plan = Plan::new(&live, Some(&image));
    let suggestion = plan.suggestion(2, &profile, false).unwrap();
    assert_eq!(suggestion.scale, Some((OctaveFootage::Ft4, OctaveFootage::Ft16)));
    assert_eq!(suggestion.fine, Some(74));
    assert!(plan.current(&live, Some(&image)));
    assert_eq!(plan.key(2), Ok(48));
    assert!(image.set_cc(target, pn::SG_SCALE, OctaveFootage::Ft16.encode(Codec::Selector(4))));
    assert!(image.set_cc(target, pn::SG_FINE, 74));
    let matched = Plan::new(&image.patch(), Some(&image));
    assert_eq!(matched.key(2), Ok(72));
    assert_eq!(profile.pitch_difference(2, matched.hz(2).unwrap()), Some(suggestion.cents));
    assert!(!plan.current(&image.patch(), Some(&image)));
    // Preserve an in-between FINE value. A scale-only move can still be useful.
    for (cc, blocked) in [(64, true), (74, false)] {
        let mut copy = original.clone();
        assert!(copy.set_ten_bit(target, pn::SG_FINE, cc_to_ten_bit(cc) + 1));
        let p = Plan::new(&copy.patch(), Some(&copy));
        if blocked {
            assert_eq!(p.suggestion(2, &profile, false), Err(Block::FineResolution));
        } else {
            assert_eq!(p.suggestion(2, &profile, false).unwrap().fine, None);
        }
    }
    live.set(target, pn::SG_COARSE, 127);
    assert_eq!(Plan::new(&live, None).suggestion(2, &profile, false), Err(Block::OtherTuning));
    // A measured FINE correction changes the recommendation.
    let correction = TuningCorrection { fine_cents: 20., ..Default::default() };
    let corrected = Plan::build(Tuning::read(&original.patch(), Some(&original)),
        InUse::CURVE.laws(), [None, None, Some(correction)], [None; 3]);
    assert_ne!(corrected.suggestion(2, &profile, false).unwrap().fine, suggestion.fine);
}

#[test]
fn shared_pitch_refuses_an_old_worker_scale_at_review_and_dispatch() {
    let left = CcTarget::Panel(0);
    let mut live = HardwarePatch::default();
    live.set(left, pn::SG_SCALE, 85); // 4'
    let mut image = ProgramImage::from_patch(&live);
    let before = Plan::new(&live, Some(&image));
    assert_eq!(before.key(0).unwrap(), 48);
    live.set(left, pn::SG_SCALE, 64); // Another encoding of 4'
    live.set(left, pn::EM_RELEASE, 99);
    assert!(before.current(&live, Some(&image)));

    live.set(left, pn::SG_SCALE, 42); // 8' queued while the worker still shows 4'
    assert!(!before.current(&live, Some(&image)));
    let pending = Plan::new(&live, Some(&image));
    assert!(!pending.current(&live, Some(&image)));
    assert!(image.set_cc(left, pn::SG_SCALE, 42));
    assert!(!pending.current(&live, Some(&image)));
    let settled = Plan::new(&live, Some(&image));
    assert!(settled.current(&live, Some(&image)));
    assert_eq!(settled.key(0).unwrap(), 60);
}

#[test]
fn shared_pitch_waits_for_a_pending_program_even_when_the_editor_has_not_moved() {
    let engine = Engine::start(ps3300_midi::EngineConfig {
        midi_enabled: false,
        ..Default::default()
    });
    let live = engine.live_patch();
    let before = Plan::review(&live, &engine, None);
    assert!(before.current_on(&live, &engine));
    let slot = ps3300_core::hardware::ProgramSlot::new(1, 4);
    engine.program_change(slot).unwrap();
    assert_eq!(engine.program_change_pending(), Some(slot));
    let pending = engine.live_patch();
    assert!(!before.current_on(&pending, &engine));
    assert!(!Plan::review(&pending, &engine, None).current_on(&pending, &engine));
    engine.shutdown();
}

#[test]
fn shared_pitch_checks_every_tuning_dial_against_the_editor() {
    let base = HardwarePatch::default();
    let image = ProgramImage::from_patch(&base);
    let plan = Plan::new(&base, Some(&image));
    for i in 0..3 {
        let panel = CcTarget::Panel(i);
        for cc in [pn::SG_COARSE, pn::SG_FINE].into_iter().chain(pn::TEMPERAMENT) {
            let mut live = base.clone();
            live.set(panel, cc, base.get(panel, cc) ^ 1);
            assert!(!plan.current(&live, Some(&image)), "panel {i} CC {cc}");
            assert!(!plan.current(&live, None));
            assert!(Plan::new(&live, None).current(&live, None));
        }
    }
}

#[test]
fn shared_pitch_rechecks_an_invisible_ten_bit_move_before_reusing_notes() {
    let mut live = HardwarePatch::default();
    let panel = CcTarget::Panel(0);
    live.set(panel, pn::SG_COARSE, 65);
    live.set(panel, pn::SG_FINE, 88);
    let mut image = ProgramImage::from_patch(&live);
    let before = Plan::new(&live, Some(&image));
    assert_eq!(before.key(0).unwrap(), 60);
    // The same two displayed CCs can put the oscillator on either
    // side of the half-semitone boundary. Neither value can be rounded.
    assert!(image.set_ten_bit(panel, pn::SG_COARSE, cc_to_ten_bit(65) + 2));
    assert_eq!(image.patch().panels, live.panels);
    assert!(!before.current(&live, Some(&image)));
    let after = Plan::new(&live, Some(&image));
    assert_eq!(after.key(0).unwrap(), 59);
    assert!(image.set_ten_bit(panel, pn::EM_RELEASE, 512));
    assert!(after.current(&live, Some(&image)));
}

#[test]
fn shared_pitch_uses_sounding_temperament_at_the_edge_of_a_semitone() {
    let mut live = HardwarePatch::default();
    for (cc, value) in [(pn::SG_COARSE, 100), (pn::SG_FINE, 91), (pn::TEMPERAMENT[8], 67), (pn::TEMPERAMENT[9], 0)] {
        live.set(CcTarget::Panel(0), cc, value);
    }
    assert_eq!(Plan::new(&live, None).key(0).unwrap(), 56);
}

#[test]
fn shared_pitch_chooses_the_closer_key_when_two_approach_the_same_note() {
    let mut live = HardwarePatch::default();
    live.panels[0][pn::TEMPERAMENT[0] as usize] = 127;
    let mut plan = Plan::new(&live, None);
    assert!(plan.key(0).is_err());
    assert_eq!(plan.alternative, Some(49));
    plan.use_alternative();
    // Full clockwise C overshoots C# on the curve. The unaltered C# is closer.
    assert_eq!(plan.key(0).unwrap(), 61);
    assert_eq!(plan.key(1).unwrap(), 61);
    assert_eq!(plan.key(2).unwrap(), 61);
    assert!(plan.alternative.is_none());
}

#[test]
fn shared_pitch_reads_the_panel_table_and_only_compatible_calibration() {
    use ps3300_core::pot_law::PotLawTables;
    let table = r#"{"format":"ps3300-pot-law/2","panels":{"CENTER":
        {"levels":[[300,450,-30.0],[451,515,0.0],[516,900,25.0]]}}}"#;
    let law = InUse::of(PotLawTables::parse(table).unwrap(), "test levels");
    let engine = Engine::start(ps3300_midi::EngineConfig {
        midi_enabled: false,
        pot_law: law,
        ..Default::default()
    });
    let live = HardwarePatch::default();
    let mut correction = TuningCorrection { fine_cents: 7., ..Default::default() };
    engine.record_session_tuning([Some(correction), Some(correction), None], std::time::Instant::now(), None);
    let before = Plan::review(&live, &engine, None);
    assert_eq!(before.keys[0].unwrap().cents, -7.); // LEFT uses the curve.
    assert_eq!(before.keys[1].unwrap().cents, 0.); // CENTER needs a table offset.
    assert!(before.current_on(&live, &engine));

    correction.table_offset_cents = Some([12.; 12]);
    engine.record_session_tuning([None, Some(correction), None], std::time::Instant::now(), None);
    assert!(!before.current_on(&live, &engine));
    let after = Plan::review(&live, &engine, None);
    assert_eq!(after.keys[1].unwrap().cents, 30.); // level 25 + offset 12 - FINE 7
    engine.shutdown();

    // One low bit crosses a level without moving the displayed C dial.
    let mut image = ProgramImage::from_patch(&live);
    assert!(image.set_ten_bit(CcTarget::Panel(1), pn::TEMPERAMENT[0], 515));
    assert_eq!(image.patch().panels, live.panels);
    let tuning = Tuning::read(&live, Some(&image));
    let center = tuning[1].sounding(law.for_panel(1), Some(correction));
    assert_eq!(center.nearest(NOTE_MIN).unwrap().cents, 5.);
}
