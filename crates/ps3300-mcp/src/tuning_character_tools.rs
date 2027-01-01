//! The tuning character on the synth: Natural, Steady or Spread, chosen with set_microtuning or
//! with the Pulse page's keys. [`pitch_of`] turns the choice into each panel's 12 pots and its
//! FINE, and they go the way set_microtuning's own tunings go.
//!
//! The pitch a panel had before the first choice is kept until Natural puts it back, FINE at the
//! synth's 10 bits and the pots at 10 bits where they go by dump. Each pot and FINE is kept and
//! compared by itself: one that was changed after a choice is the panel's own as it sounds now,
//! nothing is put back over it and the next choice starts from it, and the others go back. A tool
//! that sets a panel's 12 pots, 1977 Drift or Equal Temp in the window, and a sound that is loaded,
//! make the whole pitch the panel's own.
//!
//! A kept sound tunes its panels itself, so FINE never reaches it and the pots do.
//! [`Ps3300McpServer::keys_now`] says where the keys are by a fresh calibration, for a run to put its
//! tones right by, and which cents of the pots are there on purpose: a scale that set_microtuning or
//! one of those two buttons set since the app was started, and Spread's amounts. Any other pot counts
//! as the instrument's own error, one that came with a sound or was turned by hand too.

use std::array;

use serde_json::{Value, json};
use tokio::runtime::Handle;

use ps3300_core::beats::FINE_CC_STEP_CENTS;
use ps3300_core::phrase::{Meant, PhraseTuning, UnitTuning};
use ps3300_core::pot_law::InUse;
use ps3300_core::profile::{fresh_calibration, in_tune_in_words, pair_calibration_in_words};
use ps3300_core::scala::{Temperament, TuningCorrection, pot_on_grid, pot_sounds};
use ps3300_core::semantic::PartialSemanticPatch;
use ps3300_core::tuning_character::{MAX_SPREAD_CENTS, PanelPitch, TuningCharacter, pitch_of};

use crate::beat_tools::{Said, pitch_fields, put_fine_back};
use crate::server::{Ps3300McpServer, SetMicrotuningParams, TuningMode, Use, calibrations_readable};

const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];
/// What spread adds at most when no amount is given, cents, and the seed it deals the keys by.
const DEFAULT_SPREAD_CENTS: f32 = 6.0;
pub const DEFAULT_SPREAD_SEED: u32 = 1977;
/// Half a CC step and a hair, cents: a 10-bit value this near a CC's reading lies on that CC.
const ON_ITS_STEP: f32 = FINE_CC_STEP_CENTS as f32 / 2.0 + 0.02;
/// How far a FINE may sit from what was asked before it goes again at 10 bits, cents.
const FINE_AS_ASKED: f32 = 0.05;
/// What the page says of a calibration made under the curve while a measured pot table is in use.
pub const OLD_CALIBRATION: &str = "STEADY needs a calibration newer than the pot measurements. Nothing was changed";

/// What the page says when `panel` (0 to 2) has no calibration.
pub fn no_calibration(panel: usize) -> String {
    format!("STEADY needs a calibration of {}, which this window cannot make. Nothing was changed", PANEL_NAMES[panel])
}

/// One panel under a character.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Kept {
    /// What it had before any character was chosen.
    natural: PanelPitch,
    /// What the live patch read once the character was set. A value that reads otherwise was
    /// changed since.
    reads: PanelPitch,
    character: TuningCharacter,
    /// The sounds loaded by then (`SynthEngineState::sounds_loaded`): one loaded since brought a
    /// pitch of its own.
    loaded: u64,
}

impl Kept {
    /// The panel's own pitch now that it reads `reads` and sounds `sounds`: what each value was
    /// before the character where it still reads as the character left it, and as it sounds where it
    /// was changed since.
    fn own(&self, reads: &PanelPitch, sounds: &PanelPitch) -> PanelPitch {
        let pick = |was, left, reads: f32, sounds| if reads == left { was } else { sounds };
        PanelPitch {
            pots: array::from_fn(|k| pick(self.natural.pots[k], self.reads.pots[k], reads.pots[k], sounds.pots[k])),
            fine: pick(self.natural.fine, self.reads.fine, reads.fine, sounds.fine),
        }
    }

    /// Whether the panel is still under the character: a value it moved reads as it left it. One
    /// that moved nothing past a CC step stands while all 13 do.
    fn stands(&self, reads: &PanelPitch, loaded: u64) -> bool {
        let values = |p: &PanelPitch| p.pots.into_iter().chain([p.fine]);
        let left = || values(&self.natural).zip(values(&self.reads)).zip(values(reads));
        let moved = |was: f32, set: f32| (was - set).abs() > ON_ITS_STEP;
        self.loaded == loaded
            && if left().any(|((was, set), _)| moved(was, set)) {
                left().any(|((was, set), now)| moved(was, set) && set == now)
            } else {
                self.reads == *reads
            }
    }
}

/// A scale that set_microtuning or the window's own button set on one panel.
#[derive(Debug, Clone, Copy)]
struct Scale {
    /// What it asked of each key, cents from equal temperament.
    asks: [f32; 12],
    /// The pots that make it, cents sent. One that stands elsewhere since is no part of it.
    pots: [f32; 12],
    /// The sounds loaded by then. One loaded since brought pots of its own.
    loaded: u64,
}

/// The panels under a character and under a scale, and what the last choice said.
#[derive(Debug, Default)]
pub(crate) struct Before {
    panels: [Option<Kept>; 3],
    scales: [Option<Scale>; 3],
    said: Option<String>,
    busy: bool,
}

/// The tuning character as the window shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct CharacterNow {
    pub character: TuningCharacter,
    /// A choice is on its way to the synth.
    pub busy: bool,
    /// What plays now and holds a choice back, in the page's words.
    pub waits: Option<String>,
    /// Why the last choice was refused, while it is the last, in the page's words.
    pub refused: Option<String>,
}

struct Planned {
    panel: usize,
    natural: PanelPitch,
    to: PanelPitch,
    /// FINE is somewhere else now. One that is where it goes is not sent: over a mode that bends
    /// it, a write would make the bent value the player's own.
    moves_fine: bool,
}

impl Ps3300McpServer {
    fn before_character(&self) -> std::sync::MutexGuard<'_, Before> {
        crate::poison::lock(&self.drones().before_character, "the pitch before a tuning character")
    }

    /// Each panel's pots and FINE as the live patch reads them: on the CC grid, at once.
    fn pitch_reads(&self) -> [PanelPitch; 3] {
        let sem = self.engine().read(|s| s.semantic());
        array::from_fn(|i| PanelPitch { pots: sem.panels[i].temperament_cents, fine: sem.panels[i].fine_cents })
    }

    /// The same as the synth holds them, between CC steps where a dump left them there. The copy
    /// that is read follows an edit a tick or more later, so a value counts while it lies on the
    /// step the live patch reads.
    fn pitch_sounds(&self) -> [PanelPitch; 3] {
        let reads = self.pitch_reads();
        let (pots, fine) = (self.engine().sounding_pot_cents(), self.engine().sounding_fine_cents());
        let fresh = |ten: f32, read: f32| if (ten - read).abs() <= ON_ITS_STEP { ten } else { read };
        array::from_fn(|i| PanelPitch { pots: array::from_fn(|k| fresh(pots[i][k], reads[i].pots[k])), fine: fresh(fine[i], reads[i].fine) })
    }

    /// What `character` gives `panels`, from the pitch they have now. A panel that is under no
    /// character is Natural as it is, so Natural leaves it out.
    fn plan_character(&self, character: TuningCharacter, panels: &[usize]) -> Result<Vec<Planned>, Said> {
        let laws = self.engine().pot_law();
        let used = self.corrections();
        let (reads, sounds, loaded) = (self.pitch_reads(), self.pitch_sounds(), self.engine().read(|s| s.sounds_loaded));
        let kept = self.before_character().panels;
        let mut plans = Vec::new();
        for &panel in panels {
            let under = kept[panel].filter(|k| k.stands(&reads[panel], loaded));
            if under.is_none() && character == TuningCharacter::Natural {
                continue;
            }
            let natural = under.map_or(sounds[panel], |k| k.own(&reads[panel], &sounds[panel]));
            let to = pitch_of(character, panel, &natural, laws.for_panel(panel), used[panel].as_ref().map(|c| &c.correction)).map_err(|why| {
                let full = format!("{} has {why}, which Steady needs. Run calibrate_tuning first. Nothing was changed.", PANEL_NAMES[panel]);
                Said::new(full, no_calibration(panel))
            })?;
            let moves_fine = (to.fine - sounds[panel].fine).abs() > FINE_AS_ASKED;
            plans.push(Planned { panel, natural, to, moves_fine });
        }
        Ok(plans)
    }

    /// What plays now and moves the pitch of `panels`, so that a character has to wait: a mode, a
    /// sentence or another policy run, whose FINE and pots are not the instrument's own and whose
    /// stop puts values back under the choice, or a movement or a MIDI file on one of the panels.
    /// The page's words come with it.
    fn moves_the_pitch(&self, panels: &[usize]) -> Option<Said> {
        let engine = self.engine();
        if engine.read(|s| s.run_going()) || engine.policy_return().0 {
            return Some(Said::new(
                "a mode or a policy is playing, and the FINE and the pots it moves are not the pitch a character starts from",
                "A mode or a sentence is playing. Stop it, or press PANIC",
            ));
        }
        let file = engine.playback_panels().is_some_and(|p| panels.iter().any(|&i| p[i]));
        (file || engine.status().trajectory.is_some()).then(|| {
            Said::new("a movement or a MIDI file is playing on these panels", "A movement or a MIDI file is playing. Wait for it, or press PANIC")
        })
    }

    /// A tool has set the 12 pots of each panel `set` names TEMPERAMENT on: its pitch is the panel's
    /// own from here on, where a pot reads as a character left it by chance too.
    pub(crate) fn pots_were_set(&self, set: &[Vec<&'static str>; 3]) {
        let mut before = self.before_character();
        for (p, _) in set.iter().enumerate().filter(|(_, fields)| fields.contains(&"TEMPERAMENT")) {
            (before.panels[p], before.scales[p]) = (None, None);
        }
    }

    /// A scale was set: each panel with what it asks of the keys and the pots that went out for it, cents.
    pub(crate) fn scale_was_set(&self, panels: impl IntoIterator<Item = (usize, [f32; 12], [f32; 12])>) {
        let loaded = self.engine().read(|s| s.sounds_loaded);
        let mut before = self.before_character();
        for (p, asks, pots) in panels {
            before.scales[p] = Some(Scale { asks, pots, loaded });
        }
    }

    /// The window's own button has set the 12 pots of every panel to `t` on `root`: the record
    /// set_microtuning leaves of the same. The button's pots go by CC, and one that stood between two
    /// steps already, on the step it is set to, stays there.
    pub fn temperament_was_set(&self, t: Temperament, root: u8) {
        self.pots_were_set(&array::from_fn(|_| vec!["TEMPERAMENT"]));
        self.scale_was_set((0..3).map(|p| (p, t.offsets(root, p), t.offsets(root, p).map(pot_on_grid))));
    }

    /// What the pots are there to add, by the calibration `by`: a scale, and Spread's amounts on top. Steady
    /// has taken a scale out.
    fn meant(&self, laws: InUse, by: &[TuningCorrection; 3], sounds: &[PanelPitch; 3]) -> Meant {
        let (reads, loaded) = (self.pitch_reads(), self.engine().read(|s| s.sounds_loaded));
        let before = self.before_character();
        let scales = before.scales.map(|s| s.filter(|s| s.loaded == loaded));
        let kept: [Option<Kept>; 3] = array::from_fn(|p| before.panels[p].filter(|k| k.stands(&reads[p], loaded)));
        let own: [PanelPitch; 3] = array::from_fn(|p| kept[p].map_or(sounds[p], |k| k.own(&reads[p], &sounds[p])));
        // What the scale of panel `p` asks of key `k` while its pot stands where the scale put it.
        let asks = |p: usize, k: usize| {
            let steady = kept[p].is_some_and(|k| k.character == TuningCharacter::Steady);
            let scale = scales[p].filter(|s| !steady && (s.pots[k] - own[p].pots[k]).abs() <= ON_ITS_STEP)?;
            Some(f64::from(scale.asks[k]))
        };
        let shared = matches!(scales, [Some(l), Some(c), Some(r)] if l.asks == c.asks && l.asks == r.asks);
        let spread = |p: usize, k: usize| {
            let [now, was] = [&sounds[p], &own[p]].map(|at| pot_sounds(laws.for_panel(p), at.pots[k], k, Some(&by[p])));
            if kept[p].is_some_and(|k| matches!(k.character, TuningCharacter::Spread { .. })) { now - was } else { 0.0 }
        };
        Meant {
            scale: array::from_fn(|k| (0..3).filter(|_| shared).find_map(|p| asks(p, k)).unwrap_or(0.0)),
            apart: array::from_fn(|p| array::from_fn(|k| spread(p, k) + if shared { 0.0 } else { asks(p, k).unwrap_or(0.0) })),
        }
    }

    /// Where the synth's keys are now by a fresh calibration, for a kept sound to be put in tune by, and in
    /// words what that rests on. None where each key is to sound as it stands, and the words say why.
    pub(crate) fn keys_now(&self) -> (Option<UnitTuning>, String) {
        let laws = self.engine().pot_law();
        let fresh = fresh_calibration(&self.corrections(), laws);
        let says = in_tune_in_words(&fresh);
        let keys = fresh.ok().map(|(by, _)| {
            let sounds = self.pitch_sounds();
            UnitTuning::new(laws, &sounds.map(|p| p.pots), &by, self.meant(laws, &by, &sounds))
        });
        (keys, says)
    }

    /// Each panel's pots as they stand, cents sent.
    pub(crate) fn pots_now(&self) -> [[f32; 12]; 3] {
        self.pitch_sounds().map(|p| p.pots)
    }

    /// `tuning`, which put a kept sound in tune while the pots stood at `was`, for the pots as they stand now:
    /// the sound keeps its pitch.
    pub(crate) fn for_the_pots_now(&self, mut tuning: PhraseTuning, was: &[[f32; 12]; 3]) -> PhraseTuning {
        let Some(unit) = &mut tuning.keys else { return tuning };
        let (laws, by, now) = (self.engine().pot_law(), self.corrections(), self.pots_now());
        for (p, sounds) in unit.sounds.iter_mut().enumerate() {
            let at = |pots: &[f32; 12], k: usize| pot_sounds(laws.for_panel(p), pots[k], k, by[p].as_ref().map(|c| &c.correction));
            for (k, cents) in sounds.iter_mut().enumerate() {
                *cents += at(&now[p], k) - at(&was[p], k);
            }
        }
        tuning
    }

    /// Set `character` on `panels` (0 to 2), or with `dry_run` say what it would set. A drone that
    /// holds one of them stops first. The person's own choice, from the window's session, takes no
    /// lease and moves what they keep or have just moved, as their hand does, and it stays kept.
    pub(crate) async fn set_character(&self, character: TuningCharacter, panels: &[usize], dry_run: bool) -> Result<Value, Said> {
        if character == TuningCharacter::Steady {
            calibrations_readable(self, panels, self.engine().pot_law(), "Steady").map_err(|why| Said::new(why, OLD_CALIBRATION))?;
        }
        let mut plans = self.plan_character(character, panels)?;
        let mut stopped = None;
        let stands_still = || match self.moves_the_pitch(panels) {
            Some(why) => Err(Said::new(format!("{}. Stop it first. Nothing was changed.", why.full), format!("{}. Nothing was changed", why.page))),
            None => Ok(()),
        };
        if !dry_run && !plans.is_empty() {
            stands_still()?;
            if self.acts_for_the_person() {
                self.require_connected().map_err(|why| Said::new(why, "Connect the synth first. Nothing was changed"))?;
            } else {
                self.admit(Use::Edit)?;
            }
            let fields = pitch_fields(&patch_of(&plans));
            stopped = self.yield_drone("set_microtuning", &fields).await.map_err(|why| Said::new(why, "The pulse did not stop in time. Nothing was changed"))?;
            // One that started while the drone let go.
            stands_still()?;
            // The drone's own FINE has gone back or stays: read what is there now.
            plans = self.plan_character(character, panels)?;
        }
        let used = self.corrections();
        let table = self.engine().pot_law().table();
        let mut v = json!({
            "mode": character.name().to_lowercase(),
            "choice": character,
            "panels": plans.iter().map(|p| json!({
                "panel": p.panel + 1,
                "pots_cents": p.to.pots,
                "fine_cents": p.to.fine,
                "natural": p.natural,
                "calibration": (character == TuningCharacter::Steady).then(|| pair_calibration_in_words([used[p.panel].as_ref(); 2])),
            })).collect::<Vec<_>>(),
            "says": says(character),
        });
        if plans.is_empty() {
            v["note"] = json!("No character is set on these panels, so they are Natural as they are. Nothing was sent.");
        } else if dry_run {
            v["note"] = json!("Nothing was sent or changed, and no undo step was made.");
        }
        if dry_run || plans.is_empty() {
            v["dry_run"] = json!(dry_run);
            return Ok(v);
        }
        let partial = patch_of(&plans);
        let label = self.undo_label(&format!("Tuning: {}", character.name()));
        let pots: Vec<(usize, [f32; 12])> = plans.iter().map(|p| (p.panel, p.to.pots)).collect();
        let was = self.pitch_reads();
        // A character lies over a scale, which stands again under Natural.
        let scales = self.before_character().scales;
        let written = self.write_pitch_by_dump(&pitch_fields(&partial), &pots, |s| s.apply_semantic(label, &partial)).await;
        self.before_character().scales = scales;
        let mut warnings = Vec::new();
        if written.is_ok() {
            for p in plans.iter().filter(|p| p.moves_fine) {
                // A FINE between two CC steps goes again at 10 bits.
                if (self.pitch_reads()[p.panel].fine - p.to.fine).abs() > FINE_AS_ASKED && self.engine().has_edit_buffer() {
                    warnings.extend(put_fine_back(self.engine(), p.panel as u8, p.to.fine).err());
                }
            }
        }
        // Kept also when the edit was made and its dump did not leave: Natural undoes that too.
        let reads = self.pitch_reads();
        if written.is_ok() || reads != was {
            let loaded = self.engine().read(|s| s.sounds_loaded);
            let mut before = self.before_character();
            for p in &plans {
                before.panels[p.panel] = (character != TuningCharacter::Natural).then_some(Kept { natural: p.natural, reads: reads[p.panel], character, loaded });
            }
        }
        let (outcome, resend) = written.map_err(|why| Said::new(why, "The synth did not take the tuning. Try again"))?;
        // Under the curve pots go by CC, so one that sat between two steps comes back on a step.
        let off = |p: &Planned| (0..12).map(|k| (reads[p.panel].pots[k] - p.to.pots[k]).abs()).fold(0.0, f32::max);
        if character == TuningCharacter::Natural {
            let off = if table { 0.0 } else { plans.iter().map(off).fold(0.0, f32::max) };
            v["back_within_cents"] = json!((off * 1000.0).round() / 1000.0);
        }
        v["changed_ccs"] = json!(outcome.changed_ccs);
        v["stopped_drone"] = json!(stopped);
        warnings.extend(resend);
        if !warnings.is_empty() {
            v["pots_on_grid_error"] = json!(warnings);
        }
        Ok(v)
    }

    /// set_microtuning's modes natural, steady and spread.
    pub(crate) async fn tune_to_character(&self, p: &SetMicrotuningParams, panels: &[usize]) -> Result<Value, String> {
        let character = match p.mode {
            TuningMode::Steady => TuningCharacter::Steady,
            TuningMode::Spread => {
                let cents = p.drift_max_cents.unwrap_or(DEFAULT_SPREAD_CENTS);
                if !(0.0..=MAX_SPREAD_CENTS).contains(&cents) {
                    return Err(format!("drift_max_cents {cents} is not 0 to {MAX_SPREAD_CENTS}, what spread adds at most. Nothing was changed."));
                }
                TuningCharacter::Spread { cents, seed: p.seed.unwrap_or(DEFAULT_SPREAD_SEED) }
            }
            _ => TuningCharacter::Natural,
        };
        self.set_character(character, panels, p.dry_run.unwrap_or(false)).await.map_err(|why| why.full)
    }

    /// The tuning character as the window shows it: the first panel's that still stands, else
    /// Natural.
    pub fn character_now(&self) -> CharacterNow {
        let (reads, loaded) = (self.pitch_reads(), self.engine().read(|s| s.sounds_loaded));
        let waits = self.moves_the_pitch(&[0, 1, 2]).map(|why| why.page);
        let before = self.before_character();
        let set = (0..3).find_map(|i| before.panels[i].filter(|k| k.stands(&reads[i], loaded)));
        CharacterNow { character: set.map_or(TuningCharacter::Natural, |k| k.character), busy: before.busy, waits, refused: before.said.clone() }
    }

    /// Set `character` on all three panels for the person at the window, on `runtime`;
    /// [`Self::character_now`] shows when it is done and why it was refused. The caller takes
    /// control for the window first.
    pub fn choose_character(&self, runtime: &Handle, character: TuningCharacter) {
        {
            let mut before = self.before_character();
            if before.busy {
                return;
            }
            before.busy = true;
            before.said = None;
        }
        let server = self.clone();
        runtime.spawn(async move {
            let done = Choosing(&server);
            if let Err(why) = done.0.set_character(character, &[0, 1, 2], false).await {
                tracing::warn!("the tuning character {} was not set from the window: {}", character.name(), why.full);
                done.0.before_character().said = Some(why.page);
            }
        });
    }
}

/// A window's choice on its way, over however it ends.
struct Choosing<'a>(&'a Ps3300McpServer);

impl Drop for Choosing<'_> {
    fn drop(&mut self) {
        self.0.before_character().busy = false;
    }
}

fn patch_of(plans: &[Planned]) -> PartialSemanticPatch {
    let mut partial = PartialSemanticPatch::default();
    for p in plans {
        let to = partial.panel_mut(p.panel);
        to.temperament_cents = Some(p.to.pots);
        to.fine_cents = p.moves_fine.then_some(p.to.fine);
    }
    partial
}

/// What a choice does, for a person.
fn says(character: TuningCharacter) -> String {
    match character {
        TuningCharacter::Natural => "As the instrument is: its pots and FINE are where they were before a character was chosen.".into(),
        TuningCharacter::Steady => "Every key at its equal-tempered pitch, as the calibration measured it.".into(),
        TuningCharacter::Spread { cents, .. } => {
            format!("Up to {cents} cents added to what the instrument does, a different amount on every key. Octaves of a key share it.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ps3300_audio::AudioHub;
    use ps3300_core::cc::panel::{DLPF_CUTOFF, SG_FINE, TEMPERAMENT};
    use ps3300_core::codec::cc_to_bipolar;
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::keep::Pin;
    use ps3300_core::pot_law::{PotLaw, TABLE_PATH};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::tuning_character::spread_offsets;
    use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage};

    struct Rig {
        s: Ps3300McpServer,
        dir: PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.s.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        async fn call(&self, args: Value) -> (bool, Value) {
            let r = self.s.call_edit_tool("set_microtuning", args).await.unwrap();
            let text = r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
            // The dump and the CCs reach the synth, and the worker's copy, within a few ticks.
            tokio::time::sleep(Duration::from_millis(400)).await;
            (r.is_error != Some(true), serde_json::from_str(&text).unwrap_or(json!(text)))
        }
    }

    /// A synth whose edit buffer has been read, its pots off 0 and CENTER's FINE between two CC
    /// steps.
    async fn rig(tag: &str, pot_law: InUse) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("character-{tag}"));
        let fake = FakeSynth::new();
        fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), pot_law, ..Default::default() });
        fake.set_edit_buffer(ProgramImage::from_patch(&engine.live_patch()));
        engine.device_inquiry();
        engine.request_current_dump();
        for _ in 0..500 {
            if engine.has_edit_buffer() && engine.status().capabilities.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(engine.has_edit_buffer(), "the fake synth answered");
        let s = Ps3300McpServer::with_hub(Some(&dir), engine, PresetLibrary::new(dir.join("presets")), Arc::new(AudioHub::new()));
        let r = Rig { s, dir };
        let odd: Vec<f32> = (0..12).map(|k| cc_to_bipolar(58 + k, 100.0)).collect();
        assert!(r.call(json!({"mode": "custom_cents", "custom_cents": odd})).await.0);
        put_fine_back(r.s.engine(), 1, 7.3).unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        r
    }

    /// The pot table measured on the synth, under which pots go by dump.
    fn measured_table() -> InUse {
        let table = InUse::read(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(TABLE_PATH));
        assert!(table.table());
        table
    }

    fn cal(fine_cents: f32) -> Option<TuningCorrection> {
        Some(TuningCorrection { fine_cents, pot_cents: array::from_fn(|k| k as f32 - 5.0), ..Default::default() })
    }

    /// Natural gives back every pot and FINE as the synth held them, the 10-bit FINE between two CC
    /// steps included, after any number of characters. By CC under the curve and by dump under the
    /// measured table. Seen failing with the kept pitch taken anew at each choice.
    #[tokio::test(flavor = "multi_thread")]
    async fn natural_undoes_spread_and_steady_exactly() {
        for (tag, law) in [("curve", InUse::CURVE), ("table", measured_table())] {
            let r = rig(tag, law).await;
            let before = r.s.pitch_sounds();
            assert!((before[1].fine - 7.3).abs() < 0.1 && before[1].fine != r.s.pitch_reads()[1].fine, "{tag}: {before:?}");
            r.s.engine().record_session_tuning([cal(4.0), cal(-6.0), cal(9.0)], Instant::now(), None);

            let (ok, v) = r.call(json!({"mode": "spread", "drift_max_cents": 12, "seed": 7})).await;
            assert!(ok, "{tag}: {v:#}");
            let wide = r.s.pitch_sounds();
            for p in 0..3 {
                let by = spread_offsets(12.0, 7, p);
                for (k, by) in by.iter().enumerate() {
                    let moved = wide[p].pots[k] - before[p].pots[k];
                    assert!((moved - by).abs() <= 2.0 * ON_ITS_STEP, "{tag}: panel {p} key {k} moved {moved}, asked {by}");
                }
                assert!((wide[p].fine - before[p].fine).abs() < 1e-3, "{tag}: a spread leaves FINE alone");
            }
            // One character after another starts from the instrument, not from the last one.
            assert!(r.call(json!({"mode": "spread", "drift_max_cents": 3, "seed": 8})).await.0);
            let (ok, v) = r.call(json!({"mode": "steady"})).await;
            assert_eq!(ok, matches!(law.for_panel(0), PotLaw::Curve), "{tag}: a calibration by CC is not read under the table: {v:#}");
            if ok {
                let steady = r.s.pitch_sounds();
                assert!((steady[1].fine + 6.0).abs() < 0.9 && (steady[2].fine - 9.0).abs() < 0.9, "{steady:?}");
                assert_eq!(r.s.character_now().character, TuningCharacter::Steady);
            }
            let (ok, v) = r.call(json!({"mode": "natural"})).await;
            assert!(ok, "{tag}: {v:#}");
            assert_eq!(r.s.pitch_sounds(), before, "{tag}");
            assert_eq!(v["back_within_cents"], 0.0, "{tag}: {v:#}");
            assert_eq!(r.s.character_now().character, TuningCharacter::Natural);
            let (_, v) = r.call(json!({"mode": "natural"})).await;
            assert_eq!(v["panels"], json!([]), "{tag}: there is nothing left to undo");
        }
    }

    /// Steady without a calibration, an amount past the range and a dry run change nothing. A knob
    /// turned by hand after a choice is the hand's: Natural leaves that one and puts every other
    /// pot back, and a second Spread does not add to the first. Seen failing with the 13 values
    /// compared as one: after CENTER's FINE was turned, Natural left its pots spread.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_hand_s_edit_is_kept_and_a_refusal_changes_nothing() {
        let r = rig("hand", InUse::CURVE).await;
        let before = r.s.pitch_sounds();
        for (args, says) in [
            (json!({"mode": "steady"}), "no calibration"),
            (json!({"mode": "spread", "drift_max_cents": 26}), "is not 0 to 25"),
        ] {
            let (ok, v) = r.call(args).await;
            assert!(!ok && v.to_string().contains(says), "{v}");
        }
        let (ok, v) = r.call(json!({"mode": "spread", "dry_run": true})).await;
        assert!(ok && v["panels"].as_array().unwrap().len() == 3, "{v:#}");
        assert_eq!(r.s.pitch_sounds(), before);

        let turn = async |panel: u8, cc: u8, v: u8| {
            r.s.engine().write(|s| s.set_cc_live(CcTarget::Panel(panel), cc, v));
            tokio::time::sleep(Duration::from_millis(200)).await;
            cc_to_bipolar(v, 100.0)
        };
        let wide = json!({"mode": "spread", "drift_max_cents": 24});
        assert!(r.call(wide.clone()).await.0);
        let once = r.s.pitch_sounds();
        // CENTER's FINE and one pot of RIGHT.
        let mut own = before;
        own[1].fine = turn(1, SG_FINE, 90).await;
        own[2].pots[4] = turn(2, TEMPERAMENT[4], 20).await;
        assert!(matches!(r.s.character_now().character, TuningCharacter::Spread { .. }), "the other pots are still spread");
        assert!(r.call(wide).await.0);
        let twice = r.s.pitch_sounds();
        assert_eq!((twice[0], twice[1].pots), (once[0], once[1].pots), "the second does not add to the first");
        assert_eq!(twice[1].fine, own[1].fine);
        let (_, v) = r.call(json!({"mode": "natural"})).await;
        assert_eq!(v["panels"].as_array().unwrap().len(), 3, "{v:#}");
        assert_eq!(r.s.pitch_sounds(), own);
        assert_eq!(r.s.character_now().character, TuningCharacter::Natural);
    }

    /// Natural puts nothing back over a tuning a tool set after a choice, nor over a sound that was
    /// loaded, where a pot reads as the choice left it too. Seen failing with `pots_were_set` doing
    /// nothing and with the loads left out of `Kept::stands`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_tuning_or_a_loaded_sound_is_not_undone_by_natural() {
        let r = rig("new", InUse::CURVE).await;
        for how in ["tool", "load"] {
            assert!(r.call(json!({"mode": "spread", "drift_max_cents": 24})).await.0);
            let spread = r.s.engine().live_patch();
            if how == "tool" {
                // CENTER's first pot set to where the spread left it, the others to 10 cents.
                let mut cents = [10.0f32; 12];
                cents[0] = r.s.pitch_reads()[1].pots[0];
                assert!(r.call(json!({"mode": "custom_cents", "custom_cents": cents, "panels": [2]})).await.0);
            } else {
                r.s.engine().write(|s| s.load_patch("the same sound", spread));
                assert_eq!(r.s.character_now().character, TuningCharacter::Natural, "a loaded sound is under no character");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            let set = r.s.pitch_sounds();
            let (_, v) = r.call(json!({"mode": "natural"})).await;
            let panels = v["panels"].as_array().unwrap().len();
            assert_eq!((panels, r.s.pitch_sounds()[1]), (if how == "tool" { 2 } else { 0 }, set[1]), "{how}: {v:#}");
        }
    }

    /// Of what the pots add, a kept sound keeps the scale a tool set and what Spread puts on top, and
    /// takes the rest for an error: a pot turned by hand, a sound's own pots and, under Steady, a scale.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_kept_sound_knows_a_scale_and_a_spread_from_an_error() {
        for (tag, law) in [("keys-curve", InUse::CURVE), ("keys-table", measured_table())] {
            // The rig's own pots are a scale of 12 cents set by the tool.
            let r = rig(tag, law).await;
            let odd: [f64; 12] = array::from_fn(|k| f64::from(cc_to_bipolar(58 + k as u8, 100.0)));
            assert_eq!(r.s.keys_now(), (None, "Not put in tune: there is no calibration.".into()), "{tag}");
            let offsets = law.table().then(|| array::from_fn(|k| 4.0 - k as f32));
            let off = [30.0, -6.0, 9.0].map(|fine| cal(fine).map(|c| TuningCorrection { table_offset_cents: offsets, ..c }));
            r.s.engine().record_session_tuning(off, Instant::now(), None);
            let keys = || {
                let (keys, says) = r.s.keys_now();
                assert_eq!(says, "In tune by the calibration, just made.", "{tag}");
                keys.unwrap()
            };
            let near = |is: [f64; 12], want: [f64; 12], within: f64| is.iter().zip(want).all(|(is, want)| (is - want).abs() <= within);
            let scale = keys().meant;
            assert!(near(scale.scale, odd, 1e-3) && scale.apart == [[0.0; 12]; 3], "{tag}: {scale:.1?}");

            assert!(r.call(json!({"mode": "spread", "drift_max_cents": 24, "seed": 7})).await.0);
            let spread = keys().meant;
            assert_eq!(spread.scale, scale.scale, "{tag}: the scale lies under it");
            for (p, apart) in spread.apart.into_iter().enumerate() {
                let by = spread_offsets(24.0, 7, p);
                assert!(near(apart, by.map(f64::from), 3.0), "{tag}: panel {p} is spread by {by:.1?}, not by {apart:.1?}");
            }
            // Steady sets the pots so that only FINE is missing.
            assert!(r.call(json!({"mode": "steady"})).await.0);
            let steady = keys();
            assert_eq!(steady.meant, Meant::default(), "{tag}");
            for (p, sounds) in steady.sounds.into_iter().enumerate() {
                assert!(near(sounds, [-f64::from(off[p].unwrap().fine_cents); 12], 5.0), "{tag}: panel {p} sounds {sounds:.1?} with FINE at 0");
            }
            assert!(r.call(json!({"mode": "natural"})).await.0);
            assert_eq!(keys().meant, scale, "{tag}: the scale is there again");

            // One E turned by hand is off from the other two. With all three the scale has none.
            let turn = async |p: u8| {
                r.s.engine().write(|s| s.set_cc_live(CcTarget::Panel(p), TEMPERAMENT[4], 20));
                tokio::time::sleep(Duration::from_millis(200)).await;
                keys()
            };
            let turned = turn(1).await;
            assert_eq!(turned.meant, scale, "{tag}: a pot turned by hand");
            assert!(turned.sounds[1][4] < -40.0, "{tag}: it is heard, {:.1}", turned.sounds[1][4]);
            turn(0).await;
            let all = turn(2).await.meant;
            assert_eq!((all.scale[4], all.scale[5]), (0.0, scale.scale[5]), "{tag}: the pot of all three turned by hand");

            // A scale on one panel beats against the other two.
            assert!(r.call(json!({"mode": "custom_cents", "custom_cents": vec![20.0; 12], "panels": [3]})).await.0);
            let one = keys().meant;
            assert_eq!((one.scale, one.apart[2]), ([0.0; 12], [20.0; 12]), "{tag}");
            assert_eq!((one.apart[0][4], one.apart[0][5]), (0.0, scale.scale[5]), "{tag}: LEFT has the one before");
            let same = r.s.engine().live_patch();
            r.s.engine().write(|s| s.load_patch("another sound", same));
            assert_eq!(keys().meant, Meant::default(), "{tag}: a sound that was loaded has pots of its own");
        }
    }

    /// A kept sound keeps the drift the window's own button set as it keeps the same drift from
    /// set_microtuning, over equal pots, STEADY and SPREAD alike, and Equal Temp leaves nothing to keep. Seen
    /// failing with the button leaving no record, over STEADY with the character left standing, and under the
    /// table with the pots recorded at what was asked, where four that stood between two steps had not moved.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_temperament_from_the_window_counts_as_the_tool_s() {
        let drift = Temperament::Vintage1977Drift { seed: 1977, max_cents: 3.0 };
        for (tag, law) in [("button-curve", InUse::CURVE), ("button-table", measured_table())] {
            let r = rig(tag, law).await;
            let offsets = law.table().then_some([0.0; 12]);
            let off = [30.0, -6.0, 9.0].map(|fine| cal(fine).map(|c| TuningCorrection { table_offset_cents: offsets, ..c }));
            r.s.engine().record_session_tuning(off, Instant::now(), None);
            let meant = || r.s.keys_now().0.expect("the calibration is fresh").meant;
            // What `macro_temperament` does in the window.
            let press = async |t: Temperament| {
                r.s.engine().write(|s| s.apply_temperament(t, 2, &[0, 1, 2]));
                r.s.temperament_was_set(t, 2);
                tokio::time::sleep(Duration::from_millis(200)).await;
                meant()
            };
            assert!(r.call(json!({"mode": "vintage_drift", "seed": 1977, "drift_max_cents": 3})).await.0);
            let by_the_tool = meant();
            assert!(by_the_tool.apart.iter().flatten().any(|c| c.abs() > 2.0), "{tag}: {by_the_tool:.1?}");
            for over in ["equal", "steady", "spread"] {
                assert!(r.call(json!({"mode": "equal"})).await.0);
                assert!(r.call(json!({"mode": over, "drift_max_cents": 24, "seed": 7})).await.0, "{tag}: {over}");
                assert_ne!(meant(), by_the_tool, "{tag}: {over}");
                assert_eq!(press(drift).await, by_the_tool, "{tag}: the button over {over}");
                assert_eq!(r.s.character_now().character, TuningCharacter::Natural, "{tag}: the button over {over}");
            }
            assert_eq!(press(Temperament::Equal).await, Meant::default(), "{tag}");
        }
    }

    /// The person's choice moves the pitch of a panel they keep, as their hand does, and the panel
    /// stays kept from the press to the end, also when they turn another knob while the pots' dump is
    /// on its way. It is their own change: nothing is added to the assistant's, and the undo step
    /// names nobody else. Seen failing with everything of the person's taken out of the hands
    /// for the write, as it was, and with the page on an agent's session.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_choice_in_the_window_lifts_nothing_the_person_keeps() {
        let r = rig("kept", measured_table()).await;
        let page = r.s.window_session();
        let e = page.engine();
        e.window_took_control("Tuning character");
        e.write(|s| s.keep(Pin::Panel(0)));
        let kept = || e.read(|s| s.hands.pins().to_vec());
        let assistants = || e.read(|s| s.assistants_change().map(str::to_owned));
        let (before, theirs) = (page.pitch_sounds(), assistants());
        for character in [TuningCharacter::Spread { cents: 12.0, seed: 7 }, TuningCharacter::Natural] {
            page.choose_character(&Handle::current(), character);
            while page.character_now().busy {
                assert_eq!(kept(), [Pin::Panel(0)], "{character:?}: LEFT stays kept while it is written");
                e.write(|s| s.hands.touched(CcTarget::Panel(1), DLPF_CUTOFF, Instant::now()));
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let now = page.character_now();
            assert_eq!((now.character, now.refused), (character, None));
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(page.pitch_sounds()[0] == before[0], character == TuningCharacter::Natural, "LEFT follows the choice");
            assert_eq!(kept(), [Pin::Panel(0)], "{character:?}: and after it");
            // NATURAL uncovers the change the rig made before, and neither key adds one.
            let now = assistants();
            assert!(now.is_none() || now == theirs, "{character:?} is no change of the assistant's: {now:?}");
            assert_eq!(e.read(|s| s.history.recent_labels(1)), [format!("Tuning: {}", character.name())]);
        }
    }

    /// A mode or a sentence moves FINE and the pots, so a character chosen while one runs would take
    /// that pitch for the instrument's and have its own undone by the stop. The page and a tool are
    /// refused with nothing moved, and the page knows before the press. After the run the player's
    /// pitch is back, a choice takes, and Natural undoes it. Seen failing with only a movement and a
    /// file refused, as it was: the choice went through.
    #[tokio::test(flavor = "multi_thread")]
    async fn no_character_starts_from_the_pitch_of_a_run() {
        let r = rig("run", measured_table()).await;
        let page = r.s.window_session();
        let e = page.engine();
        let settled = async |want: &[PanelPitch; 3]| {
            for _ in 0..300 {
                if page.pitch_sounds() == *want && page.character_now().waits.is_none() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("{:?}, not {want:?}", page.pitch_sounds());
        };
        put_fine_back(e, 0, 20.0).unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        let own = page.pitch_sounds();
        let run = e.arm_restore();
        e.write_restorable(run, &[(CcTarget::Panel(0), SG_FINE, 20)], &[]).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let bent = page.pitch_sounds();
        assert!((own[0].fine - 20.0).abs() < 0.2 && bent[0].fine < -60.0, "{own:?} {bent:?}");
        let waits = page.character_now().waits.expect("the page knows that something plays");
        let spread = TuningCharacter::Spread { cents: 24.0, seed: 7 };
        for s in [&page, &r.s] {
            let why = s.set_character(spread, &[0, 1, 2], false).await.unwrap_err();
            assert!(why.page.starts_with(&waits) && why.full.contains("Nothing was changed"), "{why:?}");
        }
        assert_eq!(page.pitch_sounds(), bent, "nothing was moved");
        e.finish_restore(run).unwrap();
        settled(&own).await;
        page.set_character(spread, &[0, 1, 2], false).await.unwrap();
        assert_eq!(page.character_now().character, spread);
        page.set_character(TuningCharacter::Natural, &[0, 1, 2], false).await.unwrap();
        settled(&own).await;
    }

    /// The window's choice takes no lease, is not held back by the knob the person just moved, and
    /// says why when it is refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_window_chooses_without_a_lease_and_hears_a_refusal() {
        let r = rig("window", InUse::CURVE).await;
        let s = r.s.window_session();
        // The rig's own calls were an agent's, and their lease is not this test's subject.
        s.engine().window_took_control("Pulse");
        let settled = || async {
            while s.character_now().busy {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            s.character_now()
        };
        s.choose_character(&Handle::current(), TuningCharacter::Steady);
        let now = settled().await;
        assert_eq!((now.character, now.refused), (TuningCharacter::Natural, Some(no_calibration(0))));

        s.engine().record_session_tuning([cal(4.0), cal(-6.0), cal(9.0)], Instant::now(), None);
        s.engine().write(|st| st.hands.touched(CcTarget::Panel(0), SG_FINE, Instant::now()));
        s.choose_character(&Handle::current(), TuningCharacter::Steady);
        let now = settled().await;
        assert_eq!((now.character, now.refused), (TuningCharacter::Steady, None));
        assert!((s.pitch_sounds()[0].fine - 4.0).abs() < 0.9, "the FINE just moved by hand follows too");
        assert_eq!(s.engine().read(|st| st.hands.on(Instant::now()).len()), 1, "and is the person's still");
        assert!(s.engine().control_status().lease.is_none());
    }

    /// A calibration made under the curve says nothing of a measured pot table. The page is told so
    /// in its own words, which `pulse_rendering_and_controls_fit` draws, and an agent in full. Seen
    /// failing with the agent's words sent to the page.
    #[tokio::test(flavor = "multi_thread")]
    async fn steady_under_a_table_refuses_an_old_calibration_in_the_page_s_words() {
        let r = rig("old", measured_table()).await;
        r.s.engine().record_session_tuning([cal(4.0), cal(-6.0), cal(9.0)], Instant::now(), None);
        let before = r.s.pitch_sounds();
        let why = r.s.set_character(TuningCharacter::Steady, &[0, 1, 2], false).await.unwrap_err();
        assert!(why.full.contains("by CC under the curve") && why.full.len() > 200, "{why:?}");
        assert_eq!(why.page, OLD_CALIBRATION);
        assert_eq!(r.s.pitch_sounds(), before);
    }
}
