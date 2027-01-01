//! A reviewed Sound Lab run reuses the same planner, admission, guard, recording,
//! storage and cancellation as explore_region. It gets an ordinary session so
//! another touch in the window takes the instrument back.
use super::*;
use ps3300_audio::{HubInput, Role};
use ps3300_core::{cc::panel, codec::cc_to_ten_bit, hardware::CcTarget};
use ps3300_midi::ProgramImage;
use std::sync::Weak;

// The semantic patch cannot distinguish two values within a CC step. Read only
// the fields this review will move. This is the worker's estimate, not a PULL.
fn tracked(image: Option<&ProgramImage>, unit: u8) -> Result<Option<[u16; 2]>, String> {
    let Some(image) = image else { return Ok(None) };
    if image.attack_hold(unit) {
        return Err("An attack hold is armed on this unit. Clear it before measuring.".into());
    }
    let get = |cc| {
        image
            .ten_bit(CcTarget::Panel(unit), cc)
            .ok_or("Unknown panel field.")
    };
    Ok(Some([get(panel::DLPF_CUTOFF)?, get(panel::EM_ATTACK)?]))
}

fn review_precision(values: Option<[u16; 2]>, cc: [u8; 2]) -> (String, bool) {
    let Some([cutoff, attack]) = values else {
        return (
            "No tracked edit buffer. Only 7-bit settings can be restored.".into(),
            false,
        );
    };
    let [c, a] = cc.map(cc_to_ten_bit);
    let loss = [cutoff, attack] != [c, a];
    let mut label = format!("Tracked 10-bit values · CUTOFF {cutoff}   ATTACK {attack}");
    if loss {
        label.push_str(&format!(
            "\nCC playback may round these to {c} and {a}. Undo cannot guarantee the fine values."
        ));
    }
    (label, loss)
}

#[derive(Clone)]
pub struct LabPlan {
    route: u64,
    panics: u64,
    patch: SemanticPatch,
    fine: Option<[u16; 2]>,
    cc: [u8; 2],
    input: Weak<HubInput>,
    panel: u8,
    key: u8,
    takes: u32,
    created: Instant,
}

impl LabPlan {
    pub fn new(server: &Ps3300McpServer, panel: u8, key: u8, takes: u32) -> Result<Self, String> {
        if !(1..=3).contains(&panel) || !(48..=96).contains(&key) || !(2..=12).contains(&takes) {
            return Err("Choose one unit, a key from 48 to 96 and 2 to 12 takes.".into());
        }
        let engine = server.engine();
        let input = server
            .hub()
            .input(Role::Synth)
            .ok_or("Open the synth input in Settings first.")?;
        let route = engine.route_generation();
        let panics = engine.panic_count();
        let (patch, cc) = engine.read(|s| {
            let unit = &s.live_patch.panels[usize::from(panel - 1)];
            (
                s.semantic(),
                [
                    unit[usize::from(panel::DLPF_CUTOFF)],
                    unit[usize::from(panel::EM_ATTACK)],
                ],
            )
        });
        let plan = Self {
            fine: tracked(engine.image_on_synth().as_ref(), panel - 1)?,
            cc,
            route,
            panics,
            patch,
            input: Arc::downgrade(&input),
            panel,
            key,
            takes,
            created: Instant::now(),
        };
        plan.check(server, true)?;
        Ok(plan)
    }

    /// Cheap UI invalidation for a reviewed plan. Admission still performs
    /// the full check, including patch precision, gain and keyboard state.
    pub fn review_invalidated(&self, server: &Ps3300McpServer) -> Option<&'static str> {
        let engine = server.engine();
        if self.panics != engine.panic_count() || self.route != engine.route_generation() {
            return Some("PANIC or MIDI connection change. Review a new plan.");
        }
        if self.created.elapsed() > Duration::from_secs(120) {
            return Some("Plan expired. Review a new plan.");
        }
        match server.hub().input(Role::Synth) {
            Some(i) if i.is_live() && self.input.ptr_eq(&Arc::downgrade(&i)) => None,
            Some(i) if i.is_live() => Some("Synth input changed. Review a new plan."),
            _ => Some("Synth input lost. Reconnect and review a new plan."),
        }
    }

    pub(super) fn check(&self, server: &Ps3300McpServer, before: bool) -> Result<(), String> {
        let engine = server.engine();
        let s = engine.status();
        if self.route != engine.route_generation()
            || self.panics != engine.panic_count()
            || !s.on_hardware()
            || engine.program_change_pending().is_some()
        {
            return Err("Stopped or disconnected. Review a new plan.".into());
        }
        if s.midi_enabled
            && (!s.mode_detected || !s.capabilities.as_ref().is_some_and(|c| c.is_ps3300))
        {
            return Err("Wait for the PS-3300 identity and MIDI mode check.".into());
        }
        if !s.layout.multi_channel {
            return Err(
                "A single unit needs multi-channel MIDI. Check PROG 11 in Global mode.".into(),
            );
        }
        if !engine.read(|s| s.limiter.speaker_saver) {
            return Err("Turn on Speaker saver first.".into());
        }
        if !s.keyboard_notes_seen.held.is_empty()
            || s.trajectory.is_some()
            || s.midi_playback.is_some()
        {
            return Err("Release the keys and stop playback first.".into());
        }
        let input = server
            .hub()
            .input(Role::Synth)
            .filter(|i| i.is_live() && Weak::ptr_eq(&self.input, &Arc::downgrade(i)))
            .ok_or("The synth input changed or stopped. Check Settings.")?;
        let now = tracked(engine.image_on_synth().as_ref(), self.panel - 1)?;
        if before {
            if self.fine != now {
                return Err("Tracked 10-bit settings changed. Review a new plan.".into());
            }
            if self.created.elapsed() > Duration::from_secs(120)
                || engine.read(|s| s.semantic()) != self.patch
            {
                return Err("The patch changed or the plan expired. Review a new plan.".into());
            }
            // Status retains the last audition for display after its note-off.
            if s.audition.as_ref().is_some_and(|a| crate::clock::unix_ms() < a.until_ms) {
                return Err("Wait for the current audition to finish.".into());
            }
            if input.level_reading(0.2).is_none_or(|db| !db.is_finite() || db > -40.) {
                return Err("Wait for the synth input to fall quiet before measuring.".into());
            }
            let i = usize::from(self.panel - 1);
            if !self.patch.mixer.channel_on(i) || self.patch.mixer.channel_volume(i) == 0. {
                return Err(
                    "That unit is muted. Check its SIGNAL switch and channel volume.".into(),
                );
            }
        }
        Ok(())
    }

    async fn request(&self, server: &Ps3300McpServer, dry: bool) -> Result<Value, String> {
        self.check(server, true)?;
        let input = self.input.upgrade().ok_or("Synth input closed.")?;
        let p = ExploreRegionParams {
            name: Some(format!(
                "Lab{}",
                ["Left", "Center", "Right"][usize::from(self.panel - 1)]
            )),
            params: ["cutoff", "em_attack"]
                .into_iter()
                .map(|field| RegionKnob {
                    field: format!("panel_{}.{field}", self.panel),
                    range: None,
                })
                .collect(),
            radius: Some(0.12),
            key: Some(self.key),
            panel: Some(self.panel),
            takes: Some(self.takes),
            hold_ms: Some(900),
            input_channel: Some(input.channel + 1),
            input_device: None,
            level_guard: Some(LevelGuardParams {
                enabled: Some(true),
                ceiling_dbfs: Some(-8.),
                hold_ms: Some(150),
            }),
            atlas: None,
            recheck: None,
            dry_run: Some(dry),
            minutes_since_power_on: None,
        };
        let session = server.new_session();
        if !dry {
            session.mark(TOOL);
        }
        session.start_region(p, Some(self.clone())).await
    }

    pub async fn review(&self, server: &Ps3300McpServer) -> Result<Value, String> {
        let mut review = self.request(server, true).await?;
        let (message, loss) = review_precision(self.fine, self.cc);
        review["precision"] = json!(message);
        review["may_round"] = json!(loss);
        Ok(review)
    }

    pub async fn start(self, server: &Ps3300McpServer) -> Result<Value, String> {
        self.request(server, false).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_only_the_selected_units_low_bits_and_hold() {
        let mut image = ProgramImage::blank();
        let target = CcTarget::Panel(1);
        assert!(image.set_cc(target, panel::DLPF_CUTOFF, 64));
        assert!(image.set_cc(target, panel::EM_ATTACK, 64));
        let base = tracked(Some(&image), 1).unwrap();
        assert_eq!(base, Some([516, 516]));
        assert!(!review_precision(base, [64, 64]).1);
        assert!(image.set_ten_bit(target, panel::DLPF_CUTOFF, 517));
        assert_eq!(image.cc(target, panel::DLPF_CUTOFF), Some(64));
        let changed = tracked(Some(&image), 1).unwrap();
        assert_ne!(changed, base);
        assert!(review_precision(changed, [64, 64]).1);
        let armed = image.with_attack_hold(1, true);
        assert!(tracked(Some(&armed), 1).is_err());
        assert_eq!(tracked(Some(&armed), 0).unwrap(), Some([0, 0]));
        assert_eq!(tracked(None, 1).unwrap(), None);
    }
}
