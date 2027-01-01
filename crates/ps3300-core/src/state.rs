//! The single source of truth shared by the GUI, the MCP server and the MIDI
//! worker. Every edit goes through here so undo, the speaker saver and the
//! stored-vs-live comparison stay consistent no matter who made it.

use serde::{Deserialize, Serialize};

use crate::cables::{CableError, VirtualCable};
use crate::cc::mixer;
use crate::hardware::{CcTarget, HardwarePatch, PatchMetadata};
use crate::history::{HistoryEntry, UndoStack};
use crate::run_mixer::{Change, HandMarks};
use crate::safety::SafetyLimiter;
use crate::scala::Temperament;
use crate::semantic::{PartialSemanticPatch, SemanticPatch};

/// What the sound designer banner shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AssistantBannerState {
    pub patch_name: String,
    pub rationale: String,
    pub safety_warnings: Vec<String>,
    pub cable_instructions: String,
    /// Name of the last MCP tool called.
    pub last_tool: String,
    /// Unix milliseconds of the last MCP tool call (drives the pulsing dot).
    pub last_tool_timestamp_ms: u64,
}

/// The formant path of the last voice take a voice tool read, for the GUI's vowel chart. The
/// GUI only draws it; nothing here changes the sound.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VoiceTrail {
    /// The take's file name.
    pub source: String,
    /// Length of the span that was read, seconds.
    pub duration_s: f32,
    /// (seconds into the span, F1 Hz, F2 Hz) for frames where both were read, in time order.
    pub points: Vec<(f32, f32, f32)>,
    /// F1, F2 and confidence over the whole take, when formants were read.
    pub formants: Option<(f32, f32, f32)>,
    /// What the formant reading means for this take (a closed-mouth hum has none).
    pub note: String,
}

/// Result of an edit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EditOutcome {
    /// Speaker-saver notices produced by this edit.
    pub warnings: Vec<String>,
    /// Number of implemented CCs whose value changed.
    pub changed_ccs: usize,
}

/// A morph on the XY pad as it goes on.
#[derive(Debug, Clone)]
struct MorphRun {
    /// The live patch at the morph's first step: what an empty corner holds.
    from: HardwarePatch,
    /// The patch the morph's last step returned, to tell a step that goes on from one that
    /// follows another change to the sound.
    left: HardwarePatch,
}

/// The shared A/B preview and its undo destination, allocated only while comparing.
#[derive(Debug, Clone)]
struct StoredCompare {
    draft: HistoryEntry,
    shown: HardwarePatch,
    revision: u64,
    loaded: u64,
    route: u64,
}

/// Proof of one local staging operation. A later capture invalidates it even
/// when the new corner is byte-for-byte identical.
#[derive(Debug)]
pub struct CornerReceipt {
    generation: u64,
    added: [Option<HardwarePatch>; 4],
}

#[derive(Debug, Clone)]
pub struct SynthEngineState {
    /// What sounds, and what the synth is sent. While a policy runs, the run's values are in it; the
    /// player's own sound is [`Self::own_patch`] ([`crate::run_mixer`]).
    pub live_patch: HardwarePatch,
    pub stored_patch: HardwarePatch,
    pub history: UndoStack,
    stored_compare: Option<Box<StoredCompare>>,
    compare_interrupted: bool,
    compare_recovery: Option<u64>,
    pub limiter: SafetyLimiter,
    pub assistant_banner: AssistantBannerState,
    /// XY morph pad corners: A (top-left), B (top-right), C (bottom-left), D (bottom-right).
    /// `None` until a sound is captured there; a morph reads an empty corner as the sound it
    /// started from ([`Self::morph_xy`]), so a pad with nothing captured keeps the sound.
    pub corner_patches: [Option<HardwarePatch>; 4],
    /// What a morph reads in each empty corner, and the patch its last step left: the sound the
    /// morph started from, kept while the morph goes on, taken again once something else changed
    /// the sound (a load, an edit, an undo).
    morph: Option<MorphRun>,
    corner_generation: u64,
    /// The morph position whose mixed patch is exactly what plays, from the last
    /// XY-morph move. Any other change to the live patch, or a corner capture,
    /// clears it, so the UI can tell when its dot still tells the truth.
    pub xy_pos: Option<(f32, f32)>,
    /// Pitch swoop the engine plays on every note it sends, if any.
    pub note_swoop: Option<crate::trajectory::NoteSwoop>,
    /// The last voice take's formant path; shared so a GUI frame copies a pointer, not the path.
    pub voice_trail: Option<std::sync::Arc<VoiceTrail>>,
    /// Whole sounds loaded since the start ([`Self::load_patch`]): a policy run that sees it move
    /// goes back to the new sound when it stops, not to the one it started on.
    pub sounds_loaded: u64,
    /// Whole sounds put in place without a load ([`Self::sounds_replaced`]).
    sounds_put_in: u64,
    /// The controls that are the person's, which no agent's write reaches: moved last in the
    /// window, taken from a running job, or kept as they are.
    pub hands: crate::hands::Hands,
    /// What agents changed, to take back alone.
    pub(crate) assistant: crate::keep::Assistant,
    /// The movement the person is showing on the synth, between "watch me" and "done".
    pub(crate) watching: Option<crate::demonstrate::Watch>,
    /// The FINE a held pulse trims and puts back when it ends, as the player left it: the panel (0
    /// to 2) and its CC. [`Self::own_patch`] and every undo point hold this one, not the servo's.
    pub trimmed_fine: Option<(u8, u8)>,
    /// The mixer under the policy running now.
    pub(crate) run_mixer: Option<crate::run_mixer::RunMixer>,
    /// The channel volumes and switches set by hand since the sound was loaded.
    pub(crate) by_hand: crate::run_mixer::ByHand,
    /// The channel volumes the synth holds at a level of a run's, as far as was sent to it. The
    /// MIDI worker keeps it ([`Self::levels_on_synth_after`]).
    pub levels_on_synth: [bool; 3],
    next_cable_id: u32,
    cord_revision: u64,
}

impl Default for SynthEngineState {
    fn default() -> Self {
        let init = HardwarePatch::default();
        Self {
            live_patch: init.clone(),
            stored_patch: init,
            history: UndoStack::default(),
            stored_compare: None,
            compare_interrupted: false,
            compare_recovery: None,
            limiter: SafetyLimiter::default(),
            assistant_banner: AssistantBannerState::default(),
            corner_patches: [None, None, None, None],
            morph: None,
            corner_generation: 0,
            xy_pos: None,
            note_swoop: None,
            voice_trail: None,
            sounds_loaded: 0,
            sounds_put_in: 0,
            hands: crate::hands::Hands::default(),
            assistant: Default::default(),
            watching: None,
            trimmed_fine: None,
            run_mixer: None,
            by_hand: Default::default(),
            levels_on_synth: [false; 3],
            next_cable_id: 1,
            cord_revision: 0,
        }
    }
}

impl SynthEngineState {
    pub fn semantic(&self) -> SemanticPatch {
        SemanticPatch::from_hardware(&self.live_patch)
    }

    /// Run `f` on the player's own sound as one undoable step, then enforce safety. While a policy
    /// runs, `f` finds none of the run's values, and neither does any other change to the sound here
    /// ([`Self::as_set`]).
    pub fn edit(&mut self, label: impl Into<String>, f: impl FnOnce(&mut HardwarePatch)) -> EditOutcome {
        self.edit_naming(label, &[], f)
    }

    /// [`Self::edit`] that names the controls `named`: under a run each sounds as the player has it,
    /// also where the edit did not move it. For an edit that sets controls to fixed values.
    pub fn edit_naming(&mut self, label: impl Into<String>, named: &[(CcTarget, u8)], f: impl FnOnce(&mut HardwarePatch)) -> EditOutcome {
        let marks = self.by_hand.marks;
        let (mut outcome, saver) = self.as_set(Change::Control, named, |s| s.edit_as_set(label, marks, f));
        outcome.warnings.extend(saver);
        outcome
    }

    /// `marks` are those of the patch before the edit, for its undo entry.
    fn edit_as_set(&mut self, label: impl Into<String>, marks: HandMarks, f: impl FnOnce(&mut HardwarePatch)) -> EditOutcome {
        let before = self.live_patch.clone();
        f(&mut self.live_patch);
        let warnings = self.saver_looks();
        let changed_ccs = self.live_patch.diff(&before).count();
        if changed_ccs > 0 || self.live_patch != before {
            self.check_cord_plan(&before);
            let before = self.as_left(before);
            self.history.push(label, before, marks);
            // The morph dot no longer explains what plays (any clamp counts).
            self.xy_pos = None;
        }
        EditOutcome { warnings, changed_ccs }
    }

    /// `patch` with the FINE a held pulse trims where the player left it.
    pub(crate) fn as_left(&self, mut patch: HardwarePatch) -> HardwarePatch {
        if let Some((panel, cc)) = self.trimmed_fine {
            patch.set(CcTarget::Panel(panel), crate::cc::panel::SG_FINE, cc);
        }
        patch
    }

    /// Apply a partial semantic patch as one undoable step. In a run a channel volume or switch it
    /// names is set, also where it stood at that value already.
    pub fn apply_semantic(&mut self, label: impl Into<String>, partial: &PartialSemanticPatch) -> EditOutcome {
        self.apply_semantic_with_cable_clear(label, partial, false)
    }

    /// Clearing the drawing belongs to the same undo step as the sound.
    /// Even an empty partial patch can remove the only record of a route.
    pub fn apply_semantic_with_cable_clear(
        &mut self,
        label: impl Into<String>,
        partial: &PartialSemanticPatch,
        clear_cables: bool,
    ) -> EditOutcome {
        let named = if self.run_going() { partial.controls() } else { Vec::new() };
        let outcome = self.edit_naming(label, &named, |hw| {
            if clear_cables {
                hw.virtual_cables.clear();
            }
            let mut sem = SemanticPatch::from_hardware(hw);
            sem.apply(partial);
            sem.write_into(hw);
        });
        let channels = |&(target, cc): &(CcTarget, u8)| target == CcTarget::Mixer && (mixer::CH_VOLUME.contains(&cc) || mixer::CH_ON.contains(&cc));
        self.named_in_run(named.into_iter().filter(channels).map(|(_, cc)| cc));
        outcome
    }

    /// Record an undo point ahead of a continuous gesture (a knob drag).
    pub fn begin_gesture(&mut self, label: impl Into<String>) {
        let now = self.own_patch();
        self.push_undo(label, now);
    }

    /// Record `before` as an undo point, with what was set by hand on it: a mark counts for a
    /// volume `before` has where it was left.
    pub fn push_undo(&mut self, label: impl Into<String>, before: HardwarePatch) {
        self.history.push(label, before, self.by_hand.marks);
    }

    /// Set one CC without an undo entry (used mid-gesture and for incoming
    /// hardware moves). Returns speaker-saver notices.
    pub fn set_cc_live(&mut self, target: CcTarget, cc: u8, value: u8) -> Vec<String> {
        self.set_ccs_live(&[(target, cc, value)])
    }

    /// Set several CCs without an undo entry (a MIDI file's CC lanes), then enforce safety once,
    /// so a pair the speaker saver judges together is judged after both have moved, as when a
    /// trajectory tick moves them.
    pub fn set_ccs_live(&mut self, ccs: &[(CcTarget, u8, u8)]) -> Vec<String> {
        let named: Vec<(CcTarget, u8)> = ccs.iter().map(|c| (c.0, c.1)).collect();
        self.live_as_set(Change::Control, &named, |s| {
            for &(target, cc, value) in ccs {
                s.live_patch.set(target, cc, value);
            }
        })
    }

    /// Change the player's own sound with `f` and no undo entry, then enforce safety. `named` are the
    /// controls it sets, also where they do not move ([`Self::as_set`]). Returns the saver's notices.
    pub(crate) fn live_as_set(&mut self, change: Change, named: &[(CcTarget, u8)], f: impl FnOnce(&mut Self)) -> Vec<String> {
        let (mut warnings, saver) = self.as_set(change, named, |s| {
            s.xy_pos = None;
            f(s);
            s.saver_looks()
        });
        warnings.extend(saver);
        warnings
    }

    /// Replace the sound without an undo entry (trajectory ticks, XY morph).
    /// Cables and metadata are kept.
    pub fn set_sound_live(&mut self, sem: &SemanticPatch) -> Vec<String> {
        self.put_in_place(|hw| sem.write_into(hw))
    }

    /// Let `f` put a sound in the place of the player's own with no undo entry. It counts as another
    /// one ([`Self::sounds_replaced`]) where it moved a control of theirs.
    fn put_in_place(&mut self, f: impl FnOnce(&mut HardwarePatch)) -> Vec<String> {
        self.live_as_set(Change::Sound, &[], |s| {
            let was = s.live_patch.clone();
            f(&mut s.live_patch);
            s.sounds_put_in += u64::from(!s.live_patch.same_sound(&was));
        })
    }

    /// How often another whole sound has taken the live patch's place: a load, a program, an undo or
    /// a redo, a step of the XY pad that moved a control. A run that plays on a patch of its own has
    /// lost it when this moves. The synth's own edit buffer read back is no other sound.
    pub fn sounds_replaced(&self) -> u64 {
        self.sounds_loaded + self.sounds_put_in
    }

    /// Step back one edit. The patch brought back goes through the speaker saver: it may have
    /// been kept while the saver was off, and undo must not bring back what the saver holds down.
    /// A clamp puts its notices on the banner.
    pub fn undo(&mut self) -> Option<String> {
        if self.history.can_undo() {
            self.leave_preview_for_history();
        }
        let entry = self.history.undo(self.own_patch(), self.by_hand.marks)?;
        Some(self.bring_back(entry))
    }

    /// Put an undo or redo entry in as the live patch, with what was set by hand on it. Returns its
    /// label.
    fn bring_back(&mut self, entry: HistoryEntry) -> String {
        self.sounds_put_in += 1;
        self.check_cord_plan(&entry.patch);
        self.marks_back(&entry.patch, &entry.marks);
        self.replace_live(Change::History, entry.patch);
        entry.label
    }

    /// Step forward one edit, through the speaker saver as [`Self::undo`] is.
    pub fn redo(&mut self) -> Option<String> {
        if self.history.can_redo() {
            self.leave_preview_for_history();
        }
        let entry = self.history.redo(self.own_patch(), self.by_hand.marks)?;
        Some(self.bring_back(entry))
    }

    /// Turn the speaker saver on or off. Turning it on clamps the live patch at once, with no
    /// undo entry (undoing it would bring back what the saver holds down, and undo clamps
    /// again), so a patch made louder while it was off does not keep playing until the next
    /// edit. Returns the notices, which also go on the banner.
    pub fn set_speaker_saver(&mut self, on: bool) -> Vec<String> {
        self.limiter.speaker_saver = on;
        let warnings = self.saver_looks();
        self.note_saver(&warnings);
        warnings
    }

    /// Whether the window and all MCP sessions are showing the stored sound.
    pub fn showing_stored(&self) -> bool {
        self.stored_compare.is_some()
    }

    /// The sound A/B set aside while it plays the stored one, with the cords as they are now.
    pub fn set_aside(&self) -> Option<HardwarePatch> {
        let virtual_cables = self.live_patch.virtual_cables.clone();
        self.stored_compare.as_ref().map(|c| HardwarePatch { virtual_cables, ..c.draft.patch.clone() })
    }

    /// The window can offer one Undo while the recovered draft is the next step.
    /// A tool may already have read the interruption before the next frame.
    pub fn compare_recovery(&self) -> Option<u64> {
        self.compare_recovery.filter(|&revision| revision == self.history.revision())
    }

    /// Switch the shared preview in the same write that protects its backup. Returns whether
    /// the view changed, whether a change ended the previous compare, and saver notices.
    pub fn show_stored(&mut self, stored: bool, route: u64) -> (bool, bool, Vec<String>) {
        let interrupted = std::mem::take(&mut self.compare_interrupted);
        if stored == self.showing_stored() {
            return (false, interrupted, Vec::new());
        }
        if let Some(c) = self.stored_compare.take() {
            return (true, interrupted, self.end_compare(c.draft.patch));
        }
        self.compare_recovery = None;
        self.history.reserve_compare();
        let marks = self.by_hand.marks;
        let (backup, warnings) = self.compare_stored();
        self.stored_compare = Some(Box::new(StoredCompare {
            draft: HistoryEntry { label: "Live patch from before A/B".into(), patch: backup, marks, tag: 0, edit: 0, read: None },
            shown: self.live_patch.clone(),
            revision: self.history.revision(),
            loaded: self.sounds_loaded,
            route,
        }));
        (true, interrupted, warnings)
    }

    /// Called by the MIDI engine before releasing the write lock. Cords can change while
    /// comparing and follow the live patch back. A new route must never receive an old backup.
    pub fn settle_stored_compare(&mut self, route: u64) {
        let Some(c) = self.stored_compare.take_if(|c| {
            c.route != route || c.loaded != self.sounds_loaded || c.shown.metadata != self.live_patch.metadata
                || !c.shown.same_sound(&self.live_patch)
        }) else { return };
        self.history.recover_compare(c.revision, &c.shown, c.draft);
        self.compare_recovery = Some(self.history.revision());
        self.compare_interrupted = true;
    }

    /// Undo and Redo operate on the draft so the reverse step has the right destination.
    fn leave_preview_for_history(&mut self) {
        if let Some(c) = self.stored_compare.take() {
            self.end_compare(c.draft.patch);
            self.compare_interrupted = true;
        }
    }

    /// A/B: show the stored patch in place of the live one, keeping the live cables, through the
    /// speaker saver (the stored patch may have been kept while it was off). Returns the live
    /// patch it replaced, to hand back to [`Self::end_compare`], and the saver's notices.
    pub fn compare_stored(&mut self) -> (HardwarePatch, Vec<String>) {
        let mut shown = self.stored_patch.clone();
        shown.virtual_cables = self.live_patch.virtual_cables.clone();
        let backup = self.own_patch();
        let warnings = self.replace_live(Change::Sound, shown);
        (backup, warnings)
    }

    /// End an A/B: bring `backup` back, keeping the cables as they are now, through the speaker
    /// saver (it may have been turned on during the compare). Returns the saver's notices.
    pub fn end_compare(&mut self, mut backup: HardwarePatch) -> Vec<String> {
        backup.virtual_cables = std::mem::take(&mut self.live_patch.virtual_cables);
        self.replace_live(Change::Sound, backup)
    }

    /// Put `patch` in as the live patch with no undo entry, through the speaker saver, and put
    /// any clamp on the banner.
    fn replace_live(&mut self, change: Change, patch: HardwarePatch) -> Vec<String> {
        let warnings = self.live_as_set(change, &[], |s| s.live_patch = patch);
        self.note_saver(&warnings);
        warnings
    }

    /// A clamp made outside an edit (undo, redo, A/B, the saver turned on) is still a change to
    /// what the synth plays: say so on the banner. No clamp leaves the banner as it was.
    fn note_saver(&mut self, warnings: &[String]) {
        if !warnings.is_empty() {
            self.assistant_banner.safety_warnings = warnings.to_vec();
        }
    }

    /// Load a patch as the new stored reference (ghost rings reset). A whole new sound starts with
    /// no mark in the history ([`UndoStack::tag`]): there is no earlier sound to go back to until a
    /// caller says there is, and an undo of the load brings the mark from before it back.
    pub fn load_patch(&mut self, label: impl Into<String>, patch: HardwarePatch) -> EditOutcome {
        self.sounds_loaded += 1;
        let marks = self.by_hand.marks;
        self.forget_by_hand();
        let outcome = self.store_as(Change::Load, label, marks, patch);
        // The new sound's FINE is its own, also where it reads as the pulse's did.
        if self.trimmed_fine.take().is_some() {
            self.stored_patch = self.own_patch();
        }
        self.history.set_tag(0);
        outcome
    }

    /// [`Self::load_patch`] for the synth's own edit buffer read back: not a new sound, since
    /// what it holds may be what a policy run put there. What a run holds, and its volumes, are the
    /// run's in it, so there the player's own values stand.
    pub fn follow_dump(&mut self, label: impl Into<String>, mut patch: HardwarePatch) -> EditOutcome {
        self.keep_settings(&mut patch);
        self.store_as(Change::Read, label, self.by_hand.marks, patch)
    }

    /// [`Self::follow_dump`] for the first edit buffer of a connect, which may hold the synth's own
    /// sound where a run wrote before the link went: the caller says which is which. `own` is the
    /// player's own sound from here, with the volumes that [`Self::settings_over_levels`] put in, and
    /// `sounds` what sounds, where the run holds the controls `runs`. With no run the two are one.
    pub fn follow_connect(&mut self, label: impl Into<String>, own: HardwarePatch, sounds: &HardwarePatch, runs: &[(CcTarget, u8)]) -> EditOutcome {
        let outcome = self.store_as(Change::Read, label, self.by_hand.marks, own);
        self.sounds_at_connect(sounds, runs);
        outcome
    }

    /// `marks` are those of the patch it takes the place of.
    fn store_as(&mut self, change: Change, label: impl Into<String>, marks: HandMarks, mut patch: HardwarePatch) -> EditOutcome {
        self.name_cables(&mut patch.virtual_cables, &[]);
        let last = self.history.latest_edit();
        let (mut outcome, saver) = self.as_set(change, &[], |s| s.edit_as_set(label, marks, |hw| *hw = patch));
        outcome.warnings.extend(saver);
        self.stored_patch = self.own_patch();
        if change == Change::Read && self.history.latest_edit() != last {
            self.history.was_read(self.stored_patch.clone());
        }
        outcome
    }

    /// Make the current sound the stored reference.
    pub fn mark_stored(&mut self) {
        self.stored_patch = self.own_patch();
    }

    /// Whether the player's own sound plays otherwise than the stored one. A run they only listen to is
    /// no edit, and neither is what the speaker saver takes off a volume.
    pub fn edited_since_load(&self) -> bool {
        let mut stored = self.stored_patch.clone();
        self.limiter.enforce(&mut stored);
        !self.stopped_patch().same_sound(&stored)
    }

    /// Give a new id to every cable with none, or with one that is in `taken` or on an earlier
    /// cable of the list. A cable is unplugged and ticked off by its id, so two never share one.
    fn name_cables(&mut self, cables: &mut [VirtualCable], taken: &[String]) {
        for i in 0..cables.len() {
            let id = &cables[i].id;
            if !id.is_empty() && !taken.contains(id) && !cables[..i].iter().any(|c| &c.id == id) {
                continue;
            }
            // Past the ids a loaded patch came with, which the counter never gave out.
            cables[i].id = loop {
                let id = format!("cable-{}", self.next_cable_id);
                self.next_cable_id += 1;
                if !taken.contains(&id) && !cables.iter().any(|c| c.id == id) {
                    break id;
                }
            };
        }
    }

    /// Validate and add cables. With `replace`, existing cables are removed first.
    pub fn add_cables(&mut self, cables: Vec<VirtualCable>, replace: bool) -> Result<Vec<String>, CableError> {
        for c in &cables {
            c.validate()?;
        }
        let mut prepared = cables;
        let live: Vec<String> = self.live_patch.virtual_cables.iter().map(|c| c.id.clone()).collect();
        self.name_cables(&mut prepared, &live);
        let ids = prepared.iter().map(|c| c.id.clone()).collect();
        self.edit("Plan patch cords", |hw| {
            if replace {
                hw.virtual_cables.clear();
            }
            hw.virtual_cables.extend(prepared);
        });
        Ok(ids)
    }

    pub fn remove_cable(&mut self, id: &str) -> bool {
        let present = self.live_patch.virtual_cables.iter().any(|c| c.id == id);
        if present {
            self.edit("Remove drawn cord", |hw| hw.virtual_cables.retain(|c| c.id != id));
        }
        present
    }

    /// Changes to the wiring plan, including checklist ticks which do
    /// not create undo entries. A pending observation must cover one plan.
    pub fn cord_revision(&self) -> u64 {
        self.cord_revision
    }

    fn check_cord_plan(&mut self, other: &HardwarePatch) {
        if self.live_patch.virtual_cables != other.virtual_cables {
            self.cord_revision = self.cord_revision.wrapping_add(1);
            // Instructions belong to the plan on which they arrived.
            self.assistant_banner.cable_instructions.clear();
        }
    }

    pub fn set_cable_acknowledged(&mut self, id: &str, ack: bool) {
        for c in &mut self.live_patch.virtual_cables {
            if c.id == id && c.acknowledged_by_user != ack {
                c.acknowledged_by_user = ack;
                self.cord_revision = self.cord_revision.wrapping_add(1);
            }
        }
    }

    /// Retune the temperament pots of `panels` (indices `0..=2`).
    pub fn set_temperament(&mut self, label: impl Into<String>, panels: &[usize], offsets: impl Fn(usize) -> [f32; 12]) -> EditOutcome {
        let mut partial = PartialSemanticPatch::default();
        for &p in panels.iter().filter(|&&p| p < 3) {
            partial.panel_mut(p).temperament_cents = Some(offsets(p));
        }
        self.apply_semantic(label, &partial)
    }

    pub fn apply_temperament(&mut self, t: Temperament, root: u8, panels: &[usize]) -> EditOutcome {
        self.set_temperament(format!("Temperament: {t:?}"), panels, |p| t.offsets(root, p))
    }

    /// Bilinear morph between the four corner patches. `x` runs A to B (and
    /// C to D), `y` runs top (A, B) to bottom (C, D). Cables and metadata come
    /// from the live patch. The caller puts the result in as the live patch.
    ///
    /// A corner with nothing captured holds the sound the morph started from: the live patch at
    /// its first step, kept while each step finds the sound its last step left, and taken again
    /// once the sound changed some other way. So a pad with empty corners keeps the sound that
    /// is playing, a load before the first drag included, rather than mixing in a blank patch.
    pub fn morph_xy(&mut self, x: f32, y: f32) -> HardwarePatch {
        let mut hw = self.own_patch();
        let goes_on = self.morph.as_ref().is_some_and(|m| m.left.same_sound(&hw));
        let from = match self.morph.take() {
            Some(m) if goes_on => m.from,
            _ => hw.clone(),
        };
        let s = self.corner_patches.each_ref().map(|c| SemanticPatch::from_hardware(c.as_ref().unwrap_or(&from)));
        let x = x.clamp(0.0, 1.0);
        let y = y.clamp(0.0, 1.0);
        let top = s[0].mix(&s[1], x);
        let bottom = s[2].mix(&s[3], x);
        let sem = top.mix(&bottom, y);
        // A control the mix leaves where it stands keeps its very value: in the knobs' units a switch
        // that stands off the middle of its place would move.
        let stands = SemanticPatch::from_hardware(&hw).to_hardware(PatchMetadata::default());
        for (target, cc, value) in sem.to_hardware(PatchMetadata::default()).diff(&stands) {
            hw.set(target, cc, value);
        }
        // Under a run the volumes here are the settings, and the saver judges the levels that sound.
        if !self.run_going() {
            self.limiter.enforce(&mut hw);
        }
        self.morph = Some(MorphRun { from, left: hw.clone() });
        hw
    }

    /// Blend the four corners at `(x, y)` into the live patch with no undo
    /// entry, and remember the position as the one that still explains what
    /// plays, until another edit or a corner capture clears it. The clamped
    /// position is what is remembered, so the dot and the sound always agree.
    pub fn morph_to(&mut self, x: f32, y: f32) -> Vec<String> {
        self.morph_step(None, x, y).1
    }

    /// [`Self::morph_to`] as the window's pad and morph_xy move it, with `step` the label of the undo
    /// step the move makes, or `None` in a drag that has made its own. A move that leaves every
    /// control where it stands, as each one does with nothing captured, writes nothing and makes no
    /// step, and a saved sentence speaks on under it. Returns how many controls it moved and the
    /// speaker saver's notices.
    pub fn morph_step(&mut self, step: Option<&str>, x: f32, y: f32) -> (usize, Vec<String>) {
        let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        let mixed = self.morph_xy(x, y);
        let moved = mixed.diff(&self.own_patch()).count();
        let mut warnings = Vec::new();
        if moved > 0 {
            if let Some(label) = step {
                self.begin_gesture(label);
            }
            warnings = self.put_in_place(|hw| *hw = mixed);
        }
        self.xy_pos = Some((x, y));
        (moved, warnings)
    }

    /// Store the live patch into an XY corner (`0..=3`). A corner changing also
    /// changes what every morph position means, so the remembered one is dropped.
    pub fn capture_corner(&mut self, corner: usize) {
        if corner < 4 {
            self.corner_patches[corner] = Some(self.own_patch());
            self.corners_changed();
        }
    }

    fn corners_changed(&mut self) {
        self.corner_generation = self.corner_generation.wrapping_add(1);
        self.xy_pos = None;
        self.morph = None;
    }

    pub fn corner_generation(&self) -> u64 {
        self.corner_generation
    }

    /// Under the caller's state write lock, validate every destination before
    /// changing any. An empty slot in the input leaves that corner alone.
    pub fn stage_corners(&mut self, generation: u64, added: [Option<HardwarePatch>; 4]) -> Option<CornerReceipt> {
        if generation != self.corner_generation || added.iter().all(Option::is_none) {
            return None;
        }
        for (i, patch) in added.iter().enumerate() {
            if let Some(patch) = patch {
                let mut checked = patch.clone();
                if self.corner_patches[i].is_some() || !self.limiter.enforce(&mut checked).is_empty() || checked != *patch {
                    return None;
                }
            }
        }
        for (dst, src) in self.corner_patches.iter_mut().zip(&added) {
            if src.is_some() {
                dst.clone_from(src);
            }
        }
        self.corners_changed();
        Some(CornerReceipt { generation: self.corner_generation, added })
    }

    /// Remove only this batch. Never restore live bytes or move the morph dot.
    pub fn undo_staging(&mut self, receipt: &CornerReceipt) -> bool {
        if self.corner_generation != receipt.generation
            || receipt.added.iter().zip(&self.corner_patches).any(|(added, now)| added.is_some() && added != now)
        {
            return false;
        }
        for (dst, added) in self.corner_patches.iter_mut().zip(&receipt.added) {
            if added.is_some() {
                *dst = None;
            }
        }
        self.corners_changed();
        true
    }

    pub fn metadata(&self) -> &PatchMetadata {
        &self.live_patch.metadata
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cables::JackId;
    use crate::cc::{mixer, panel};
    use crate::semantic::PartialPanelParams;

    #[test]
    fn edits_are_undoable_and_safety_applies() {
        let mut s = SynthEngineState::default();
        let p = PartialSemanticPatch {
            all_panels: Some(PartialPanelParams { peak: Some(0.9), reso_intensity: Some(0.9), ..Default::default() }),
            mixer: Some(crate::semantic::PartialMixerParams { ch1_volume: Some(1.0), ..Default::default() }),
            ..Default::default()
        };
        let out = s.apply_semantic("Assistant: scream", &p);
        assert!(!out.warnings.is_empty());
        assert_eq!(s.live_patch.mixer[usize::from(mixer::CH1_VOLUME)], crate::safety::CAP_STACKED);
        assert_eq!(s.history.recent_labels(1), vec!["Assistant: scream".to_string()]);
        assert_eq!(s.undo().as_deref(), Some("Assistant: scream"));
        assert_eq!(s.live_patch.get(CcTarget::Panel(0), panel::DLPF_PEAK), s.stored_patch.get(CcTarget::Panel(0), panel::DLPF_PEAK));
        assert!(s.redo().is_some());
    }

    /// An edit keeps the mark of the place it is made at. A whole sound starts with none, and Undo
    /// and Redo go between the two.
    #[test]
    fn a_whole_sound_starts_with_no_mark_and_its_undo_brings_the_old_one_back() {
        let mut s = SynthEngineState::default();
        let with = |cutoff: u8| {
            let mut p = HardwarePatch::default();
            p.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, cutoff);
            p
        };
        s.history.set_tag(7);
        s.edit("CUTOFF", |p| *p = with(20));
        assert_eq!(s.history.tag(), 7);
        s.load_patch("Load: another", with(90));
        assert_eq!(s.history.tag(), 0);
        s.undo().unwrap();
        assert_eq!(s.history.tag(), 7);
        s.redo().unwrap();
        assert_eq!(s.history.tag(), 0);
    }

    /// All three panels in extreme dual resonance with every mixer volume full: the saver caps
    /// each volume at `CAP_STACKED` when it is on.
    fn screaming() -> PartialSemanticPatch {
        PartialSemanticPatch {
            all_panels: Some(PartialPanelParams { peak: Some(0.9), reso_intensity: Some(0.95), ..Default::default() }),
            mixer: Some(crate::semantic::PartialMixerParams {
                ch1_volume: Some(1.0),
                ch2_volume: Some(1.0),
                ch3_volume: Some(1.0),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn volumes(s: &SynthEngineState) -> [u8; 3] {
        mixer::CH_VOLUME.map(|cc| s.live_patch.mixer[usize::from(cc)])
    }

    const CAPPED: [u8; 3] = [crate::safety::CAP_STACKED; 3];

    /// Edits made while the saver was off leave loud patches on the undo and redo stacks. With
    /// the saver on again, stepping onto them must not play them at full volume.
    #[test]
    fn undo_and_redo_bring_nothing_back_past_the_speaker_saver() {
        let mut s = SynthEngineState::default();
        s.limiter.speaker_saver = false;
        s.apply_semantic("scream", &screaming());
        let cutoff = PartialSemanticPatch {
            all_panels: Some(PartialPanelParams { cutoff: Some(0.3), ..Default::default() }),
            ..Default::default()
        };
        s.apply_semantic("darker", &cutoff);
        assert_eq!(volumes(&s), [127; 3], "the saver was off for both edits");
        // On again by the field alone, as a caller that does not clamp would leave it.
        s.limiter.speaker_saver = true;
        assert_eq!(s.undo().as_deref(), Some("darker"));
        assert_eq!(volumes(&s), CAPPED, "undo brought back a patch the saver holds down");
        assert!(s.assistant_banner.safety_warnings.iter().any(|w| w.contains("Speaker saver")), "{:?}", s.assistant_banner.safety_warnings);
        assert_eq!(s.redo().as_deref(), Some("darker"));
        assert_eq!(volumes(&s), CAPPED, "redo brought back a patch the saver holds down");
    }

    #[test]
    fn turning_the_saver_on_clamps_the_live_patch_with_no_undo_step() {
        let mut s = SynthEngineState::default();
        s.set_speaker_saver(false);
        s.apply_semantic("scream", &screaming());
        assert_eq!(volumes(&s), [127; 3]);
        let undo = s.history.len();
        let w = s.set_speaker_saver(true);
        assert!(s.limiter.speaker_saver);
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(volumes(&s), CAPPED, "the loud patch kept playing after the saver came back on");
        assert_eq!(s.history.len(), undo, "the clamp is no undo step");
        assert_eq!(s.assistant_banner.safety_warnings, w);
        assert!(s.set_speaker_saver(false).is_empty(), "turning it off clamps nothing");
    }

    /// A/B shows the stored patch, which may have been kept while the saver was off, and ends by
    /// bringing back a live patch that may have been made while it was off.
    #[test]
    fn a_b_shows_and_brings_back_patches_through_the_speaker_saver() {
        let mut s = SynthEngineState::default();
        s.set_speaker_saver(false);
        s.apply_semantic("scream", &screaming());
        s.mark_stored();
        s.apply_semantic("quiet", &PartialSemanticPatch {
            mixer: Some(crate::semantic::PartialMixerParams { ch1_volume: Some(0.2), ..Default::default() }),
            ..Default::default()
        });
        s.add_cables(vec![VirtualCable::new(JackId::SampleHoldOut1, JackId::ExtFreqControl(2), "S&H pitch")], false).unwrap();
        let live = s.live_patch.clone();
        s.limiter.speaker_saver = true;
        let (backup, w) = s.compare_stored();
        assert_eq!(backup, live);
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(volumes(&s), CAPPED, "A/B played the stored patch past the saver");
        assert_eq!(s.live_patch.virtual_cables, live.virtual_cables, "the live cables stay up during A/B");
        assert_eq!(s.live_patch.get(CcTarget::Panel(0), panel::DLPF_PEAK), s.stored_patch.get(CcTarget::Panel(0), panel::DLPF_PEAK));

        // The loud live patch, made with the saver off, comes back after the saver went on.
        let mut s = SynthEngineState::default();
        s.set_speaker_saver(false);
        s.apply_semantic("scream", &screaming());
        let (backup, _) = s.compare_stored();
        s.set_speaker_saver(true);
        let w = s.end_compare(backup);
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(volumes(&s), CAPPED, "ending A/B brought back a patch the saver holds down");
    }

    #[test]
    fn no_op_edit_leaves_history_alone() {
        let mut s = SynthEngineState::default();
        s.apply_semantic("nothing", &PartialSemanticPatch::default());
        assert!(!s.history.can_undo());
    }

    #[test]
    fn cables_get_ids_and_validate() {
        let mut s = SynthEngineState::default();
        let ids = s
            .add_cables(vec![VirtualCable::new(JackId::SampleHoldOut1, JackId::ExtFreqControl(2), "S&H pitch")], false)
            .unwrap();
        assert_eq!(ids, vec!["cable-1".to_string()]);
        assert!(s.add_cables(vec![VirtualCable::new(JackId::ExtPwmControl(1), JackId::ExtPwmControl(2), "")], false).is_err());
        assert!(s.remove_cable("cable-1"));
        assert!(s.live_patch.virtual_cables.is_empty());
        s.undo();
        assert_eq!(s.live_patch.virtual_cables.len(), 1);
    }

    fn with_wiring_note() -> SynthEngineState {
        let mut state = SynthEngineState::default();
        let cable = VirtualCable::new(JackId::Mg1Out(1), JackId::ExtCutoffControl(2), "Sweep");
        state.add_cables(vec![cable], false).unwrap();
        state.assistant_banner.cable_instructions = "Take MG1 from LEFT to CENTER".into();
        state
    }

    #[test]
    fn cord_revision_tracks_real_changes_even_when_the_plan_returns() {
        let mut state = with_wiring_note();
        let id = state.live_patch.virtual_cables[0].id.clone();
        let first = state.cord_revision();
        state.set_cable_acknowledged("absent", true);
        state.set_cable_acknowledged(&id, false);
        assert_eq!(state.cord_revision(), first);
        state.set_cable_acknowledged(&id, true);
        state.set_cable_acknowledged(&id, false);
        assert_ne!(state.cord_revision(), first);
        let prior = state.cord_revision();
        state.remove_cable(&id);
        let removed = state.cord_revision();
        assert_ne!(removed, prior);
        state.undo().unwrap();
        assert_ne!(state.cord_revision(), removed);
    }

    #[test]
    fn cord_instructions_leave_with_the_drawing() {
        let mut state = with_wiring_note();
        let note = state.assistant_banner.cable_instructions.clone();
        let id = state.live_patch.virtual_cables[0].id.clone();
        state.set_cable_acknowledged(&id, true);
        state.edit("Modulation", |hw| hw.panels[1][panel::DLPF_MOD_EXT as usize] = 42);
        let (backup, _) = state.compare_stored();
        state.end_compare(backup);
        assert_eq!(state.assistant_banner.cable_instructions, note, "same route through a tick, a knob and A/B");
        assert!(state.remove_cable(&id));
        assert!(state.assistant_banner.cable_instructions.is_empty(), "the removed route was still advertised");
    }

    #[test]
    fn cord_instructions_are_not_a_presets_wiring() {
        let mut state = with_wiring_note();
        let mut replacement = state.live_patch.clone();
        replacement.virtual_cables[0].from = JackId::Mg1Out(3);
        state.load_patch("Another sound", replacement);
        assert!(state.assistant_banner.cable_instructions.is_empty(), "reused ID retained an unrelated wiring step");
    }

    #[test]
    fn cord_instructions_expire_with_undo_and_redo() {
        let mut state = with_wiring_note();
        state.undo().unwrap();
        assert!(state.assistant_banner.cable_instructions.is_empty(), "undo kept the outgoing step");
        state.assistant_banner.cable_instructions = "No cords needed".into();
        state.redo().unwrap();
        assert!(state.assistant_banner.cable_instructions.is_empty(), "redo kept the outgoing step");
    }

    /// No two cables share an id, whether they come in one batch, beside a loaded patch's own ids
    /// or in the loaded patch, so unplugging one leaves the rest. Seen failing with each id checked
    /// against the live patch alone: the batch kept "a" twice. Seen failing with the counter's id
    /// taken unchecked: the cable with no name took "cable-2" from the one that asked for it.
    #[test]
    fn no_two_cables_share_an_id() {
        let cable = |id: &str| VirtualCable { id: id.into(), ..VirtualCable::new(JackId::SampleHoldOut1, JackId::ExtFreqControl(2), "") };
        let unique = |s: &SynthEngineState| {
            let ids: std::collections::BTreeSet<_> = s.live_patch.virtual_cables.iter().map(|c| &c.id).collect();
            assert_eq!(ids.len(), s.live_patch.virtual_cables.len(), "{:?}", s.live_patch.virtual_cables);
        };
        let mut s = SynthEngineState::default();
        let ids = s.add_cables(vec![cable("a"), cable("a"), cable(""), cable("cable-2")], false).unwrap();
        assert_eq!((ids[0].as_str(), ids[3].as_str()), ("a", "cable-2"), "an id free to use is kept");
        unique(&s);
        assert!(s.remove_cable("a"));
        assert_eq!(s.live_patch.virtual_cables.len(), 3, "unplugging one took only that one");

        // A preset saved with its cables, loaded into a fresh session whose counter starts at 1.
        let mut s = SynthEngineState::default();
        s.load_patch("preset", HardwarePatch { virtual_cables: vec![cable(""), cable("cable-1"), cable("cable-1")], ..Default::default() });
        unique(&s);
        s.add_cables(vec![cable("")], false).unwrap();
        unique(&s);
    }

    #[test]
    fn corner_batch_rejects_late_conflicts_unsafe_patches_and_identical_recapture() {
        let mut s = SynthEngineState::default();
        let live = s.live_patch.clone();
        let mut unsafe_patch = live.clone();
        unsafe_patch.set(CcTarget::Panel(0), panel::DLPF_PEAK, 127);
        unsafe_patch.set(CcTarget::Panel(0), panel::RESO_INT, 127);
        unsafe_patch.set(CcTarget::Mixer, mixer::CH1_VOLUME, 127);
        let staged = || [Some(live.clone()), None, None, Some(live.clone())];
        assert!(s.stage_corners(0, [Some(live.clone()), None, None, Some(unsafe_patch)]).is_none());
        assert!(s.corner_patches.iter().all(Option::is_none));
        s.capture_corner(1);
        assert!(s.stage_corners(0, staged()).is_none());
        let generation = s.corner_generation();
        assert!(s.stage_corners(generation, [Some(live.clone()), Some(live.clone()), None, None]).is_none());
        assert!(s.corner_patches[0].is_none());
        let receipt = s.stage_corners(generation, staged()).unwrap();
        s.capture_corner(3);
        assert!(!s.undo_staging(&receipt));
        assert_eq!(s.corner_patches.each_ref().map(Option::is_some), [true, true, false, true]);
        assert_eq!(s.live_patch, live);
    }

    #[test]
    fn corner_batch_resets_the_empty_corner_baseline_and_undo_leaves_the_sound_alone() {
        let mut s = SynthEngineState::default();
        s.capture_corner(0);
        s.live_patch.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 22);
        s.morph_to(0., 0.);
        let current = s.live_patch.clone();
        assert_ne!(cutoff(&current), 22);
        let receipt = s.stage_corners(s.corner_generation(), [None, Some(current.clone()), None, None]).unwrap();
        assert!(s.xy_pos.is_none());
        assert_eq!(cutoff(&s.morph_xy(1., 1.)), cutoff(&current));
        s.live_patch.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 43);
        assert!(s.undo_staging(&receipt));
        assert!(!s.undo_staging(&receipt));
        assert_eq!(cutoff(&s.live_patch), 43);
        assert_eq!(s.corner_patches.each_ref().map(Option::is_some), [true, false, false, false]);
    }

    #[test]
    fn morph_corners_and_centre() {
        let mut s = SynthEngineState::default();
        for (i, cutoff) in [0, 127, 0, 127].into_iter().enumerate() {
            let mut corner = HardwarePatch::default();
            corner.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, cutoff);
            s.corner_patches[i] = Some(corner);
        }
        assert_eq!(s.morph_xy(0.0, 0.0).get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 0);
        assert_eq!(s.morph_xy(1.0, 1.0).get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 127);
        let mid = s.morph_xy(0.5, 0.5).get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        assert!((63..=64).contains(&mid), "{mid}");
    }

    /// One step of the window's XY drag.
    fn drag(s: &mut SynthEngineState, x: f32, y: f32) -> HardwarePatch {
        s.morph_to(x, y);
        s.live_patch.clone()
    }

    fn cutoff(p: &HardwarePatch) -> u8 {
        p.get(CcTarget::Panel(0), panel::DLPF_CUTOFF)
    }

    /// A preset loaded with nothing captured on the pad: the first drag anywhere keeps the sound
    /// that plays, where a blank corner patch would have replaced it. With one corner captured, a
    /// drag moves between that corner and the sound the drag started from, and back again exactly.
    #[test]
    fn the_first_xy_drag_after_a_load_keeps_the_live_sound() {
        let mut s = SynthEngineState::default();
        let mut preset = HardwarePatch::default();
        for p in 0..3u8 {
            preset.set(CcTarget::Panel(p), panel::DLPF_CUTOFF, 90);
            preset.set(CcTarget::Panel(p), panel::DLPF_PEAK, 40);
        }
        preset.set(CcTarget::Mixer, mixer::CH1_VOLUME, 100);
        s.load_patch("Load preset: Glass", preset.clone());
        for (x, y) in [(0.3, 0.7), (1.0, 0.0), (0.0, 1.0), (0.5, 0.5)] {
            let live = drag(&mut s, x, y);
            assert!(live.same_sound(&preset), "a drag to ({x}, {y}) changed the sound: {:?}", live.diff(&preset).collect::<Vec<_>>());
        }

        // Corner A holds a darker sound; the other three are empty.
        s.edit("darker", |hw| hw.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 20));
        s.capture_corner(0);
        s.load_patch("Load preset: Glass", preset.clone());
        assert_eq!(cutoff(&drag(&mut s, 1.0, 1.0)), 90, "an empty corner holds the loaded sound");
        assert_eq!(cutoff(&drag(&mut s, 0.0, 0.0)), 20, "corner A holds what was captured there");
        assert_eq!(cutoff(&drag(&mut s, 1.0, 0.0)), 90, "back to an empty corner: the sound the drag started from");
        // A load between two drags: the empty corners take the new sound.
        let mut next = preset.clone();
        next.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 60);
        s.load_patch("Load preset: Next", next);
        assert_eq!(cutoff(&drag(&mut s, 1.0, 1.0)), 60, "the empty corners follow the sound loaded since");
    }

    /// With nothing captured the pad finds the sound it holds, to the value: a switch that a MIDI file
    /// left off the middle of its place stays there, and so does a volume set over the speaker saver's
    /// cap while a run holds it lower. So a move writes nothing, makes no step, leaves Redo, and is no
    /// other sound to a run. Toward a captured corner it is one sound and one step.
    #[test]
    fn a_pad_with_nothing_captured_is_no_other_sound() {
        const LEFT: CcTarget = CcTarget::Panel(0);
        const CH1: u8 = mixer::CH1_VOLUME;
        let mut s = SynthEngineState::default();
        let mut preset = HardwarePatch::default();
        for (target, cc, value) in [(LEFT, panel::DLPF_CUTOFF, 90), (CcTarget::Mixer, CH1, 127), (CcTarget::Mixer, mixer::CH1_ON, 127)] {
            preset.set(target, cc, value);
        }
        s.load_patch("Load preset: Glass", preset);
        s.set_cc_live(LEFT, panel::SG_MOD_ON, 100);
        s.edit("LEFT CUTOFF", |hw| hw.set(LEFT, panel::DLPF_CUTOFF, 40));
        s.undo();
        s.begin_run();
        s.set_run_ccs(&[(LEFT, panel::DLPF_PEAK, 120), (LEFT, panel::RESO_INT, 120), (CcTarget::Mixer, CH1, 120)]);
        let seen = |s: &SynthEngineState| (s.live_patch.clone(), s.own_patch(), s.sounds_replaced(), s.history.len());
        let was = seen(&s);
        assert!(was.0.get(CcTarget::Mixer, CH1) < was.1.get(CcTarget::Mixer, CH1), "the saver holds the run's level under the setting");
        for (x, y) in [(0.3, 0.7), (1.0, 0.0), (0.5, 0.5)] {
            assert_eq!(s.morph_step(Some("XY morph"), x, y), (0, Vec::new()));
            assert_eq!(s.xy_pos, Some((x, y)));
        }
        assert_eq!(seen(&s), was);

        s.capture_corner(0);
        s.set_cc_live(LEFT, panel::DLPF_CUTOFF, 10);
        assert_eq!(s.morph_step(Some("XY morph"), 0.0, 0.0).0, 1, "the cutoff, and not the volume as set");
        assert_eq!((cutoff(&s.live_patch), s.setting(CcTarget::Mixer, CH1)), (90, 127));
        assert_eq!(s.live_patch.get(CcTarget::Mixer, CH1), crate::safety::CAP_SINGLE, "what sounds is the saver's still");
        assert_eq!((s.sounds_replaced(), s.history.len()), (was.2 + 1, (was.3.0 + 1, 0)));
        s.end_run();
        let same = s.semantic();
        s.set_sound_live(&same);
        assert_eq!(s.sounds_replaced(), was.2 + 2, "the switch goes to the middle of its place");
        s.set_sound_live(&same);
        assert_eq!(s.sounds_replaced(), was.2 + 2, "the sound that is there is no other one");
    }

    /// The remembered morph position is only kept while it still explains what
    /// plays: any CC move, sound replacement or corner capture drops it.
    #[test]
    fn the_morph_position_is_forgotten_when_the_sound_moves_on() {
        let mut s = SynthEngineState::default();
        assert_eq!(s.xy_pos, None);
        s.morph_to(0.25, 0.75);
        assert_eq!(s.xy_pos, Some((0.25, 0.75)));
        s.set_cc_live(CcTarget::Panel(0), panel::DLPF_CUTOFF, 10);
        assert_eq!(s.xy_pos, None);
        s.morph_to(0.5, 0.5);
        assert_eq!(s.xy_pos, Some((0.5, 0.5)));
        s.capture_corner(0);
        assert_eq!(s.xy_pos, None);
        s.morph_to(0.0, 1.0);
        assert_eq!(s.xy_pos, Some((0.0, 1.0)));
        // Undo restores through replace_live, which forgets the position too.
        s.begin_gesture("before");
        s.morph_to(0.25, 0.25);
        assert!(s.undo().is_some());
        assert_eq!(s.xy_pos, None);
    }

    #[test]
    fn temperament_targets_selected_panels_only() {
        let mut s = SynthEngineState::default();
        s.apply_temperament(Temperament::JustIntonationMajor, 0, &[1]);
        let sem = s.semantic();
        assert!(sem.panels[0].temperament_cents.iter().all(|&c| c == 0.0));
        assert!((sem.panels[1].temperament_cents[4] + 13.686).abs() < 0.5);
    }
}
