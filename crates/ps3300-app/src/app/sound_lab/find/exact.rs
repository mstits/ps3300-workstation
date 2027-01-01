//! A reversible trial uses the current program image, including the bits a CC cannot represent.
use super::*;
use ps3300_core::hardware::CcTarget;
use ps3300_midi::{
    engine::{DialEdit, ExactDial, SentAt},
    sysex::ProgramImage,
};
use std::{
    sync::mpsc::{Receiver, TryRecvError},
    time::Instant,
};

type Read = Receiver<Result<ProgramImage, String>>;

#[derive(Default)]
pub(super) struct Detail {
    dial: ExactDial,
    draft: Option<Draft>,
}

const DIAL_GROUPS: [&[ExactDial]; 3] = {
    use ExactDial::*;
    [&[Attack, Decay, Sustain, Release], &[R1, R2, R3, Intensity], &[Level]]
};

impl Detail {
    pub(super) fn releases(
        original: ProgramImage,
        stamp: (u64, u64, u64),
        protect: [bool; 3],
        values: [u16; 3],
    ) -> Self {
        Self {
            dial: ExactDial::Release,
            draft: Some(Draft { original, stamp, protect, values }),
        }
    }

    /// The CC namespace is different on the mixer. Match the whole field
    /// and start a fresh draft even if the last visit used this dial.
    pub(super) fn for_panel(panel: usize, cc: u8) -> Option<Self> {
        let dial = DIAL_GROUPS.into_iter().flatten().copied()
            .find(|d| d.field(panel) == (CcTarget::Panel(panel as u8), cc))?;
        Some(Self { dial, draft: None })
    }

    pub(super) fn name(&self) -> &'static str {
        label(self.dial)
    }
}

struct Draft {
    original: ProgramImage,
    stamp: (u64, u64, u64),
    protect: [bool; 3],
    values: [u16; 3],
}

fn label(dial: ExactDial) -> &'static str {
    use ExactDial::*;
    match dial {
        Attack => "Attack",
        Decay => "Decay",
        Sustain => "Sustain",
        Release => "Release",
        R1 => "Resonator 1",
        R2 => "Resonator 2",
        R3 => "Resonator 3",
        Intensity => "Intensity",
        Level => "Mixer level",
    }
}

fn tip(dial: ExactDial) -> &'static str {
    use ExactDial::*;
    match dial {
        Attack => "Raise Attack for a softer entrance. Hold the key to hear the swell.",
        Decay => "Lower Decay for a shorter pluck. A high Sustain can hide the difference.",
        Sustain => "Hold a key. Sustain sets the level after the initial peak fades.",
        Release => "Tap a key. Release sets how long the sound lasts after you lift your finger.",
        Intensity => "Intensity brings out the three resonator peaks. Start with a small change.",
        R1 | R2 | R3 => {
            "Move one peak to change the vowel color. Low Intensity can hide this change."
        }
        Level => {
            "This adjusts the panel’s mixer channel. Try a quieter balance first. The channel switch stays put."
        }
    }
}

enum Step {
    Before(Instant, Read),
    Sending(Receiver<SentAt>),
    Settle(Instant),
    Readback(Instant, Read),
    Playing,
    // No pending work. Keep the starting image and the stop seen by the player.
    Interrupted(u64),
    Finished(&'static str),
}

pub(super) struct Trial {
    dial: ExactDial,
    title: &'static str,
    home: ProgramImage,
    idea: ProgramImage,
    route: u64,
    panic: u64,
    revision: u64,
    returning: bool,
    step: Step,
}

fn release(image: &ProgramImage, i: usize) -> u16 {
    image
        .ten_bit(CcTarget::Panel(i as u8), pn::EM_RELEASE)
        .expect("panel release")
}

fn linger(home: &ProgramImage, protect: [bool; 3], amount: u16) -> ProgramImage {
    let mut idea = home.clone();
    for (i, locked) in protect.into_iter().enumerate() {
        if !locked {
            let value = (release(home, i) + amount).min(1023);
            idea.set_ten_bit(CcTarget::Panel(i as u8), pn::EM_RELEASE, value);
        }
    }
    idea
}

impl Ps3300App {
    pub(super) fn precise_controls(&mut self, ui: &mut Ui, home: ProgramImage) {
        let f = &mut self.lab.finder;
        f.review = None;
        let detail = &mut f.detail;
        let was = detail.dial;
        ui.separator();
        for group in DIAL_GROUPS {
            ui.horizontal_wrapped(|ui| {
                for &d in group {
                    ui.selectable_value(&mut detail.dial, d, label(d));
                }
            });
        }
        let dial = detail.dial;
        if was != dial {
            detail.draft = None;
            f.message.clear();
        }
        ui.label(tip(dial));
        let stamp = (
            self.engine.route_generation(),
            self.engine.panic_count(),
            self.engine.read(|s| s.history.revision()),
        );
        if detail
            .draft
            .as_ref()
            .is_some_and(|d| d.stamp != stamp || d.original != home || d.protect != f.protect)
        {
            detail.draft = None;
            f.message = "Review the new starting values.".into();
        }
        let start = std::array::from_fn(|i| dial.read(&home, i));
        let draft = detail.draft.get_or_insert_with(|| Draft {
            original: home.clone(),
            stamp,
            protect: f.protect,
            values: start,
        });
        let mut idea = home.clone();
        for (i, name) in UNITS.iter().enumerate() {
            if f.protect[i] {
                continue;
            }
            let v = &mut draft.values[i];
            let readout = ui.colored_label(
                PANEL_COLORS[i],
                format!("{name}   {}   {} to {v} / 1023", label(dial), start[i]),
            );
            ui.horizontal(|ui| {
                if ui.small_button("-1").clicked() {
                    *v = v.saturating_sub(1);
                }
                ui.add(egui::Slider::new(v, 0..=1023).smart_aim(false))
                    .labelled_by(readout.id);
                if ui.small_button("+1").clicked() {
                    *v = (*v + 1).min(1023);
                }
                if ui.small_button("Reset").clicked() {
                    *v = start[i];
                }
            });
            ui.horizontal(|ui| {
                for (name, delta) in [("Less", -64), ("More", 64)] {
                    if ui.small_button(name).clicked() {
                        *v = v.saturating_add_signed(delta).min(1023);
                    }
                }
                ui.small("64 steps at a time");
            });
            let (target, cc) = dial.field(i);
            idea.set_ten_bit(target, cc, *v);
            if *v != start[i] && target != CcTarget::Mixer {
                f.marks.push((i, cc, DialChange::Exact(start[i], *v)));
            }
        }
        if !f.message.is_empty() {
            ui.colored_label(KORG_ORANGE, &f.message);
        }
        if !f.protect.contains(&false) {
            ui.label("Choose a panel above.");
            return;
        }
        let mut check = idea.patch();
        if !self
            .engine
            .read(|s| s.limiter.enforce(&mut check))
            .is_empty()
        {
            ui.label("Speaker saver would change levels. Reduce the proposed value.");
            return;
        }
        ui.label("Review is silent. Try the edit, play a key, then keep or return.");
        if ui
            .add_enabled(idea != home, egui::Button::new("Try exact edit"))
            .clicked()
        {
            self.begin_exact(home, idea, dial, label(dial), stamp);
        }
    }

    pub(in crate::app) fn exact_trial(&self) -> bool {
        self.lab.finder.trial.is_some()
    }

    /// Tests: an exact edit under way, on `image`.
    #[cfg(test)]
    pub(in crate::app) fn test_exact_trial(&mut self, image: ProgramImage) {
        let (dial, step) = (ExactDial::default(), Step::Finished(""));
        let (route, panic, revision) = (self.engine.route_generation(), self.engine.panic_count(), 0);
        self.lab.finder.trial = Some(Trial { dial, title: "Exact edit", home: image.clone(), idea: image, route, panic, revision, returning: false, step });
    }

    pub(super) fn linger_controls(&mut self, ui: &mut Ui, home: ProgramImage) {
        let f = &mut self.lab.finder;
        let Some(r) = &f.review else { return };
        ui.label(Direction::Linger.why());
        let max = (0..3)
            .filter(|&i| !f.protect[i])
            .map(|i| 1023 - release(&home, i))
            .max()
            .unwrap_or(0);
        if max == 0 || home.patch().diff(&r.base).next().is_some() {
            ui.label("Wait for the current sound or choose another panel.");
            return;
        }
        let mut amount = f.fine.filter(|v| v.0 == f.pick).map_or_else(
            || (max.min(384) / [4, 2, 1][f.pick]).max(1),
            |v| v.1.min(max),
        );
        ui.add(egui::Slider::new(&mut amount, 1..=max).text("Added steps"));
        f.fine = Some((f.pick, amount));
        let idea = linger(&home, f.protect, amount);
        for (i, name) in UNITS.iter().enumerate().take(3) {
            let from = release(&home, i);
            let to = release(&idea, i);
            if from != to {
                f.marks.push((i, pn::EM_RELEASE, DialChange::Exact(from, to)));
                ui.colored_label(
                    PANEL_COLORS[i],
                    format!("{name}   Release   {from} to {to} / 1023"),
                );
            }
        }
        ui.label("Only Release changes. Wait for verification, then play a key. Stored programs stay untouched.");
        if !f.message.is_empty() {
            ui.label(&f.message);
        }
        if ui.button("Try Linger").clicked() {
            let (route, panic, revision) = (r.route, r.panic, r.revision);
            self.begin_exact(
                home,
                idea,
                ExactDial::Release,
                "Linger",
                (route, panic, revision),
            );
        }
    }

    fn begin_exact(
        &mut self,
        home: ProgramImage,
        idea: ProgramImage,
        dial: ExactDial,
        title: &'static str,
        (route, panic, revision): (u64, u64, u64),
    ) {
        match self.read_exact(route) {
            Ok(rx) => {
                self.lab.finder.trial = Some(Trial {
                    dial,
                    title,
                    home,
                    idea,
                    route,
                    panic,
                    revision,
                    returning: false,
                    step: Step::Before(Instant::now(), rx),
                });
                self.lab.finder.review = None;
                self.lab.finder.message.clear();
                self.lab.finder.detail.draft = None;
            }
            Err(reason) => {
                tracing::warn!("Exact edit could not start. {reason}");
                self.lab.finder.message = reason;
            }
        }
    }

    fn read_exact(&self, route: u64) -> Result<Read, String> {
        self.ready_find()?;
        self.engine.verify_current_image(route)
    }

    pub(super) fn run_exact(&mut self, ui: &mut Ui) {
        let Some(mut t) = self.lab.finder.trial.take() else {
            return;
        };
        ui.heading(t.title);
        if let Err(reason) = self.advance_exact(ui, &mut t) {
            tracing::warn!("Exact edit stopped. {reason}");
            self.lab.finder.message = reason;
            if !t.returning && matches!(t.step, Step::Before(..)) {
                return; // The first edit was never submitted.
            }
            // Drop all outstanding receivers. A queued edit may already be on
            // the wire. Its low bits cannot be recovered from ordinary Undo.
            t.step = Step::Interrupted(self.engine.panic_count());
            ui.ctx().request_repaint();
        }
        if let Step::Finished(message) = t.step {
            self.lab.finder.message = message.into();
        } else {
            self.lab.finder.trial = Some(t);
        }
    }

    fn advance_exact(&mut self, ui: &mut Ui, t: &mut Trial) -> Result<(), String> {
        let e = &self.engine;
        if !matches!(t.step, Step::Interrupted(_))
            && (e.route_generation() != t.route || e.panic_count() != t.panic)
        {
            return Err(
                "PANIC or connection change. Check the current sound. No automatic restore.".into(),
            );
        }
        let (from, to) = if t.returning {
            (&t.idea, &t.home)
        } else {
            (&t.home, &t.idea)
        };
        if !matches!(t.step, Step::Playing | Step::Interrupted(_)) {
            ui.spinner();
            ui.label(if t.returning {
                "Checking the original sound…"
            } else {
                "Checking the edit on the PS-3300…"
            });
            ui.ctx().request_repaint_after(Duration::from_millis(35));
        }
        match &t.step {
            Step::Before(at, rx) | Step::Readback(at, rx) => {
                let before = matches!(t.step, Step::Before(..));
                if at.elapsed() > Duration::from_secs(3) {
                    return Err(
                        "Read timed out. Check the current sound before trying again.".into(),
                    );
                }
                let expected = if before { from } else { to };
                let confirmed = match rx.try_recv() {
                    Ok(result) => &result? == expected,
                    Err(TryRecvError::Empty) => return Ok(()),
                    Err(_) => false,
                };
                if !confirmed {
                    return Err(if before { "Sound changed. Nothing sent. Review again." }
                        else { "The synth did not confirm the edit. Check the current sound before continuing." }.into());
                }
                if e.read(|s| s.history.revision()) != t.revision {
                    return Err("Another edit was made. Review the new sound.".into());
                }
                if before {
                    self.ready_find()?;
                    self.touch("Find a Sound");
                    let values = std::array::from_fn(|i| {
                        (t.dial.read(from, i) != t.dial.read(to, i)).then(|| t.dial.read(to, i))
                    });
                    t.step = Step::Sending(self.engine.send_exact_edit(DialEdit {
                        dial: t.dial,
                        expected: from.clone(),
                        values,
                        route: t.route,
                        panic: t.panic,
                        revision: t.revision,
                        valid_until: Instant::now() + Duration::from_millis(500),
                    })?);
                    if from.patch().diff(&to.patch()).next().is_some() {
                        t.revision = t.revision.wrapping_add(1);
                    }
                } else {
                    tracing::info!("Exact full edit buffer verified. Restore = {}", t.returning);
                    t.step = if t.returning {
                        Step::Finished("Original sound restored and verified on the PS-3300.")
                    } else {
                        Step::Playing
                    };
                }
            }
            Step::Sending(rx) => match rx.try_recv() {
                Ok(result) => t.step = Step::Settle(result?),
                Err(TryRecvError::Empty) => (),
                Err(_) => return Err("MIDI worker stopped. Check the current sound.".into()),
            },
            Step::Settle(at) => {
                if at.elapsed() >= Duration::from_millis(300) {
                    let now = Instant::now();
                    t.step = Step::Readback(now, e.verify_current_image(t.route)?);
                }
            }
            Step::Finished(_) => (),
            Step::Interrupted(seen) => {
                ui.colored_label(KORG_ORANGE, "Trial interrupted");
                ui.label(&self.lab.finder.message);
                for (i, name) in UNITS.iter().enumerate().take(3) {
                    let start = t.dial.read(&t.home, i);
                    if start != t.dial.read(&t.idea, i) {
                        ui.label(format!("{name} {} started at {start} / 1023", label(t.dial)));
                    }
                }
                if e.panic_count() != *seen {
                    return Err("PANIC stopped the comparison. No automatic restore.".into());
                }
                if e.route_generation() != t.route {
                    ui.label("Connection changed. These values belong to the previous connection.");
                } else if e.read(|s| s.history.revision()) != t.revision
                    || e.image_on_synth().as_ref() != Some(&t.idea)
                {
                    ui.label("The current sound no longer matches the trial. Check the instrument.");
                } else {
                    ui.label("Release all keys. Return only if the entire edit still matches.");
                    if ui.button("Check and return").clicked() {
                        // Only this new click authorizes a return after PANIC.
                        // Never adopt a different route, revision or patch.
                        self.ready_find()?;
                        let rx = e.verify_probe_image(t.route)?;
                        t.panic = *seen;
                        t.returning = true;
                        t.step = Step::Before(Instant::now(), rx);
                        self.lab.finder.message.clear();
                        return Ok(());
                    }
                }
                ui.label("Dismiss discards these starting values without changing the synth.");
                if ui.button("Dismiss").clicked() {
                    t.step = Step::Finished("Comparison closed. Check the current sound.");
                }
            }
            Step::Playing => {
                if e.read(|s| s.history.revision()) != t.revision
                    || e.image_on_synth().as_ref() != Some(to)
                {
                    return Err(
                        "The sound changed. Your latest settings stand. Review again.".into(),
                    );
                }
                ui.colored_label(VFD_CYAN, "Verified on the PS-3300");
                for (i, name) in UNITS.iter().enumerate().take(3) {
                    if t.dial.read(from, i) != t.dial.read(to, i) {
                        ui.label(format!("{name}   {} / 1023", t.dial.read(to, i)));
                    }
                }
                ui.label("Tap a key and listen after you let go.");
                if ui.button("Return to original").clicked() {
                    let now = Instant::now();
                    match self.read_exact(t.route) {
                        Ok(rx) => {
                            t.returning = true;
                            t.step = Step::Before(now, rx);
                        }
                        Err(reason) => {
                            tracing::warn!("Exact return could not start. {reason}");
                            self.lab.finder.message = reason;
                        }
                    }
                } else if ui.button("Keep edit").clicked() {
                    t.step = Step::Finished("Sound kept in the edit buffer.");
                }
                ui.label(&self.lab.finder.message);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linger_one_step_preserves_protected_and_saturated_panels() {
        let mut home = ProgramImage::from_patch(&HardwarePatch::default());
        for (i, value) in [480, 511, 1023].into_iter().enumerate() {
            assert!(home.set_ten_bit(CcTarget::Panel(i as u8), pn::EM_RELEASE, value));
        }
        let mut idea = linger(&home, [false, true, false], 1);
        assert_eq!(release(&idea, 0), 481);
        assert!(idea.set_ten_bit(CcTarget::Panel(0), pn::EM_RELEASE, 480));
        assert_eq!(idea, home);
    }
}
