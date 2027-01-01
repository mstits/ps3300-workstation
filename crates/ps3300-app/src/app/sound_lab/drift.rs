//! A check is always started by a person. The clock only prompts for another reading.
use super::*;
use ps3300_mcp::server::drift_check::{Check, Reference};

#[derive(Default)]
pub(super) struct Drift {
    known: bool,
    minutes: f32,
    reference: Option<Reference>,
    waiting: Option<Receiver<Result<Reference, String>>>,
    began: Option<std::time::Instant>,
    error: String,
    adjust: bool,
}

impl Drift {
    pub(super) fn active(&self) -> bool {
        self.waiting.is_some()
    }

    /// As when the reading that was waited for came back with `why`.
    #[cfg(test)]
    pub(super) fn test_refused(&mut self, why: &str) {
        let (to, from) = mpsc::channel();
        to.send(Err(why.to_owned())).unwrap();
        self.waiting = Some(from);
        self.poll(&egui::Context::default());
        assert_eq!(self.error, why);
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.waiting.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(reference)) => self.reference = Some(reference),
            Ok(Err(error)) => {
                tracing::warn!("The tuning check gave no reading. {error}");
                self.error = error;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = "The reference check was interrupted.".into()
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
        }
        self.waiting = None;
        self.adjust = false;
    }
}

impl Ps3300App {
    pub(super) fn drift_page(&mut self, ui: &mut Ui) {
        let blocked = self.comparing()
            || self.slot_write.is_some()
            || self.recorder.busy()
            || self.recorder.going().is_some()
            || self.lab.sweep.playing();
        let drift = &mut self.lab.tracker;
        if drift.active() {
            let seconds = drift.began.map_or(0., |s| s.elapsed().as_secs_f32());
            ui.add(
                egui::ProgressBar::new((seconds / 30.).min(0.99))
                    .text(format!("Measuring · {seconds:.0} s")),
            );
            ui.label("Listening to each panel. Leave the keyboard and controls clear.");
            ui.label("If you stop, start a new tuning reference before checking again.");
            return;
        }
        ui.colored_label(VFD_CYAN, "WARM-UP   /   TRACK MY TUNING");
        if let Some(r) = &drift.reference {
            ui.label(&r.report);
            let elapsed = r.elapsed();
            ui.small(format!("Last check started {:.1} min ago. Repeat at 10-minute intervals. No automatic playback.",elapsed));
            ui.ctx().request_repaint_after(Duration::from_secs(5));
            if ui.button("End session and clear reference").clicked() {
                *drift = Drift::default();
                return;
            }
        } else {
            ui.label("Use a quiet, steady sound with all three panels audible. Start at low monitor volume. Mute the call output.");
            ui.checkbox(&mut drift.known, "I know when I switched the synth on");
            if drift.known {
                ui.horizontal(|ui| {
                    ui.label("Minutes since power-on");
                    ui.add(
                        egui::DragValue::new(&mut drift.minutes)
                            .range(0. ..=1440.)
                            .speed(0.1),
                    );
                });
                ui.label("For a cold start, take the first reading within 5 minutes.");
            }
        }
        ui.separator();
        ui.label("Plays C4, G4 and C5 on each panel · about 30 seconds");
        ui.label("Your first check defines the target, including custom tuning. Only measurements are kept locally. No audio files.");
        let ready = drift.reference.as_ref().is_some_and(Reference::can_adjust);
        if ready {
            ui.checkbox(
                &mut drift.adjust,
                "Automatically correct drift on this check",
            );
            ui.small("Two consistent changes required. At most one FINE step per panel, six cents total. Undo reverses the adjustment. No program write.");
        } else {
            drift.adjust = false;
            ui.label("Correction becomes available after two checks at least one minute apart.");
        }
        if blocked {
            ui.label("Finish recording, A/B, WRITE or the sweep first.");
        }
        if !drift.error.is_empty() {
            home_short::label(ui, Some(WARN_ORANGE), &drift.error);
        }
        let label = if drift.adjust {
            "Play, measure and correct"
        } else if drift.reference.is_some() {
            "Play and compare"
        } else {
            "Play and set reference"
        };
        if ui.add_enabled(!blocked, egui::Button::new(label)).clicked() {
            let (Some(server), Some(rt)) = (&self.guard_server, self.recorder.runtime_handle())
            else {
                drift.error = NOT_RUNNING.into();
                return;
            };
            match Check::prepare(
                server,
                drift.reference.as_ref(),
                drift.known.then_some(drift.minutes),
                drift.adjust,
            ) {
                Ok(check) => {
                    let (tx, rx) = mpsc::channel();
                    drift.waiting = Some(rx);
                    drift.began = Some(std::time::Instant::now());
                    drift.error.clear();
                    rt.spawn(async move {
                        let _ = tx.send(check.run().await);
                    });
                    ui.ctx().request_repaint();
                }
                Err(e) => drift.error = e,
            }
        }
    }
}

#[test]
fn active_lab_drift_shows_stop_and_disables_navigation() {
    super::tests::check_active_window(Page::Instrument, |lab, rx| {
        lab.instrument.tab_drift();
        lab.tracker.waiting = Some(rx);
    });
}
