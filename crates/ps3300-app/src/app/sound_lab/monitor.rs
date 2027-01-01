//! Read-only comparison against a user mark. Keep no audio streams alive.
use super::{LED_RED, VFD_CYAN, WARN_ORANGE};
use ps3300_audio::{HubInput, HubStats};
use ps3300_midi::engine::TickLateness;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

// The first bucket has no lower edge. The other buckets start at the
// preceding upper edge, including the open-ended final bucket.
fn late_wakes(edges_ms: &[u64], counts: &[u64], previous: &[u64]) -> (u64, u64) {
    let mut short = 0;
    let mut long = 0;
    for (i, (&lower, &count)) in edges_ms.iter().zip(counts.iter().skip(1)).enumerate() {
        let delta = count.saturating_sub(previous.get(i + 1).copied().unwrap_or(0));
        if lower >= 10 {
            long += delta;
        } else if lower >= 5 {
            short += delta;
        }
    }
    (short, long)
}

fn elapsed_label(seconds: u64) -> String {
    let minutes = seconds / 60;
    let seconds = seconds % 60;
    if minutes < 60 {
        format!("{minutes:02}:{seconds:02}")
    } else {
        format!("{}:{:02}:{seconds:02}", minutes / 60, minutes % 60)
    }
}

fn skip_label(event: ps3300_midi::engine::GridSkip) -> String {
    let age = if event.age_ms < 1000 {
        "<1 s".to_owned()
    } else {
        elapsed_label(event.age_ms / 1000)
    };
    let unit = if event.places == 1 { "tick" } else { "ticks" };
    format!(
        "Last skip  {age} ago   /   {:.1} ms late   /   {} {unit}",
        event.late_ms, event.places
    )
}

struct Mark {
    when: Instant,
    route: u64,
    input: Option<Weak<HubInput>>,
    audio: HubStats,
    midi: TickLateness,
}

impl Mark {
    fn matches(&self, route: u64, input: Option<&Arc<HubInput>>) -> bool {
        self.route == route
            && match (&self.input, input) {
                (None, None) => true,
                (Some(old), Some(new)) => old.ptr_eq(&Arc::downgrade(new)),
                _ => false,
            }
    }
}

type Reading = Result<Option<f32>, &'static str>;

#[derive(Default)]
pub(super) struct Monitor {
    mark: Option<Mark>,
    meter: Option<(Weak<HubInput>, Instant, Reading)>,
}

impl Monitor {
    // Measure uses the same 100 ms peak. A fast GUI must not copy the
    // audio window on every frame or show a previous stream's last level.
    fn level(&mut self, input: &Arc<HubInput>) -> Reading {
        let weak = Arc::downgrade(input);
        if let Some((last, time, db)) = &self.meter
            && last.ptr_eq(&weak)
            && time.elapsed() < Duration::from_millis(100)
        {
            return *db;
        }
        let db = input.checked_level(0.1);
        self.meter = Some((weak, Instant::now(), db));
        db
    }

    pub(super) fn show_input(
        &mut self,
        ui: &mut eframe::egui::Ui,
        input: Option<&Arc<HubInput>>,
    ) {
        if let Some(i) = input {
            ui.label(format!(
                "{}   /   IN {}   /   {} Hz",
                i.device,
                u32::from(i.channel) + 1,
                i.sample_rate
            ));
            if !i.is_live() {
                self.meter = None;
                ui.colored_label(LED_RED, "SYNTH INPUT   /   No live audio · Check Settings");
            } else {
                let db = match self.level(i) {
                    Ok(Some(db)) => db,
                    Ok(None) => {
                        ui.colored_label(VFD_CYAN, "SYNTH INPUT   /   LIVE     Waiting for level");
                        return;
                    }
                    Err(reason) => {
                        ui.colored_label(LED_RED, reason);
                        return;
                    }
                };
                let color = if db > -8. { LED_RED } else { VFD_CYAN };
                ui.horizontal(|ui| {
                    ui.colored_label(color, "SYNTH IN   /   LIVE");
                    ui.monospace(format!("{db:6.1} dBFS"));
                    ui.add(
                        eframe::egui::ProgressBar::new(((db + 72.) / 72.).clamp(0., 1.))
                            .desired_width(ui.available_width().min(170.))
                            .fill(color),
                    );
                })
                .response
                .on_hover_text("Peak over 100 ms. Live means audio buffers are arriving, even during silence.");
            }
        } else {
            self.meter = None;
            ui.colored_label(WARN_ORANGE, "No synth input · Check Settings");
            #[cfg(target_os = "macos")]
            ui.label("Check the input in Settings and microphone access for PS-3300 in macOS Privacy & Security.");
            #[cfg(not(target_os = "macos"))]
            ui.label("Check the synth input in Settings.");
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut eframe::egui::Ui,
        route: u64,
        midi: &TickLateness,
        input: Option<&Arc<HubInput>>,
    ) {
        ui.ctx().request_repaint_after(Duration::from_millis(150));
        let audio = input.map(|i| i.stats()).unwrap_or_default();
        self.show_input(ui, input);
        ui.horizontal(|ui| {
            if ui
                .button("Mark now")
                .on_hover_text(
                    "Count changes from here. Keeps the session totals and plays nothing.",
                )
                .clicked()
            {
                self.mark = Some(Mark {
                    when: Instant::now(),
                    route,
                    input: input.map(Arc::downgrade),
                    audio,
                    midi: midi.clone(),
                });
            }
            if self.mark.is_some() && ui.button("Clear mark").clicked() {
                self.mark = None;
            }
        });
        let (old, previous) = if let Some(mark) = &self.mark {
            if !mark.matches(route, input) {
                ui.colored_label(WARN_ORANGE, "Route or input changed · Mark again");
                return;
            }
            let s = mark.when.elapsed().as_secs();
            ui.colored_label(
                VFD_CYAN,
                format!("SINCE MARK   {}", elapsed_label(s)),
            );
            (Some(&mark.midi), mark.audio)
        } else {
            ui.colored_label(VFD_CYAN, "MIDI SINCE LAUNCH   /   AUDIO SINCE OPEN");
            (None, HubStats::default())
        };
        let delta = |f: fn(&TickLateness) -> u64| f(midi).saturating_sub(old.map_or(0, f));
        let wakes = delta(|m| m.ticks.iter().sum());
        if wakes > 0 {
            let mean_ms = delta(|m| m.total_tick_us) as f64 / wakes as f64 / 1000.;
            ui.monospace(format!("Mean grid delay  {mean_ms:.3} ms"))
                .on_hover_text("Time from the scheduled grid position to the start of the worker tick. Audio input latency is separate.");
        }
        let total = delta(|m| m.ticks_skipped);
        let playing = delta(|m| m.skipped_in_playback);
        let audition = delta(|m| m.skipped_in_audition);
        let busy = delta(|m| m.skipped_before_wait);
        ui.monospace(format!("Skipped ticks  {total}     In playback  {playing}"))
            .on_hover_text("Playback counts grid skips during a live policy, a movement or a MIDI file. A skip can occur without losing a note.");
        if audition > 0 {
            ui.colored_label(WARN_ORANGE, format!("During audition  {audition}"))
                .on_hover_text("Skipped grid positions while an audition was armed or a release was pending. Can overlap playback.");
        }
        let during = delta(|m| m.skipped_during_wait);
        let timer = delta(|m| m.skipped_in_timer_call);
        let after = delta(|m| m.skipped_after_wait);
        let unknown = delta(|m| m.skipped_without_wait);
        ui.monospace(format!("Wait   Before {busy}   During {during}   After {after}"))
            .on_hover_text(format!(
                "Skipped grid positions by phase. Of those during a wait, {timer} were inside a single Mac timer call, including any delay getting CPU time. {unknown} had no wait record. Playback and audition can overlap these counts."
            ));
        let (short, long) = late_wakes(
            &midi.bucket_edges_ms,
            &midi.ticks,
            old.map_or(&[][..], |m| m.ticks.as_slice()),
        );
        ui.monospace(format!("Late wakes   5 to <10 ms  {short}    10+ ms  {long}"))
            .on_hover_text("Counts late starts on the 10 ms grid. One late wake can skip several ticks.");
        // Don't explain a playback warning with a later unrelated idle stall.
        let recent = if playing > 0 { midi.last_playback_skip } else if audition > 0 { midi.last_audition_skip } else { midi.last_skip };
        if total > 0
            && let Some(event) = recent
        {
            if playing > 0 { ui.label("Most recent playback skip"); }
            else if audition > 0 { ui.label("Most recent audition skip"); }
            if let Some(w) = event.wait {
                if let Some(t)=w.timer {
                    ui.monospace(format!("macOS timer {:.2} ms · {} timeout · {} retry",t.kernel_ms,t.timeouts,t.interrupts))
                        .on_hover_text(format!("Elapsed across timer system calls, including descheduling. Events {}. Fallback sleep {}.", t.events, t.fallback));
                }
                ui.monospace(format!("Wait {:.2} ms requested / {:.2} ms elapsed", w.requested_ms, w.elapsed_ms))
                    .on_hover_text(format!("{:.2} ms from return to worker tick. Audition pending or held: {}.", w.after_return_ms, w.audition));
            }
            let playback = if event.in_playback {
                "A live policy, a movement or a MIDI file was active."
            } else {
                "No live policy, movement or MIDI file was active."
            };
            ui.monospace(skip_label(event)).on_hover_text(format!(
                "{playback} {} of {} grid positions had already passed before the last wait. This measures worker timing, independent of pitch drift.",
                event.before_wait, event.places
            ));
        }
        if playing > 0 {
            ui.colored_label(WARN_ORANGE, "Ticks skipped during playback · Check the timing");
        } else if total > 0 {
            ui.label("Mark before playing to isolate the next passage.");
        }
        if input.is_some() {
            let frames = audio.dropped_frames.saturating_sub(previous.dropped_frames);
            let errors = audio.stream_errors.saturating_sub(previous.stream_errors);
            let lost = audio
                .reader_overruns
                .saturating_sub(previous.reader_overruns);
            let callbacks = audio.callbacks.saturating_sub(previous.callbacks);
            ui.monospace(format!("Callbacks  {callbacks}     Lost frames  {frames}"));
            ui.monospace(format!(
                "Stream errors  {errors}     Reader overruns  {lost}"
            ));
            if frames > 0 || errors > 0 || lost > 0 {
                ui.colored_label(WARN_ORANGE, "Audio interrupted · Check the take");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overnight_marks_and_recent_skips_have_readable_ages() {
        assert_eq!(elapsed_label(3599), "59:59");
        assert_eq!(elapsed_label(3600), "1:00:00");
        assert_eq!(elapsed_label(36061), "10:01:01");
        let mut skip = ps3300_midi::engine::GridSkip {
            wait: None,
            age_ms: 999,
            places: 1,
            late_ms: 15.05,
            before_wait: 0,
            in_playback: false,
        };
        assert!(skip_label(skip).contains("<1 s ago"));
        assert!(skip_label(skip).ends_with("1 tick"));
        skip.age_ms = 3_600_000;
        skip.places = 3;
        assert!(skip_label(skip).contains("1:00:00 ago"));
        assert!(skip_label(skip).ends_with("3 ticks"));
    }

    #[test]
    fn the_meter_never_reuses_a_level_from_an_identically_named_input() {
        let mut monitor = Monitor::default();
        let (a, mut writer) = HubInput::synthetic("lab", 0, 8000);
        let (b, _writer) = HubInput::synthetic("lab", 0, 8000);
        writer.push(&[0.5; 800]);
        assert!((monitor.level(&a).unwrap().unwrap() + 6.02).abs() < 0.01);
        assert_eq!(monitor.level(&b), Ok(None));
        drop(b);
        assert!(monitor.meter.unwrap().0.upgrade().is_none());
    }

    #[test]
    fn late_wakes_separate_half_ticks_from_full_ticks_and_include_the_last_bucket() {
        let edges = ps3300_midi::engine::LATENESS_EDGES_MS;
        let ticks = [80, 40, 20, 7, 4, 3, 2, 1];
        assert_eq!(late_wakes(&edges, &ticks, &[]), (7, 10));
        assert_eq!(late_wakes(&edges, &ticks, &ticks), (0, 0));
    }

    #[test]
    fn a_mark_counts_only_new_wakes_in_each_band() {
        let edges = ps3300_midi::engine::LATENESS_EDGES_MS;
        let mark = [1, 3, 5, 8, 10, 0, 0, 2];
        let now = [3, 4, 6, 9, 10, 0, 0, 3];
        // One wake 5 to 10 ms late and one wake at least 100 ms late. The latter
        // counts once even though the worker skipped multiple grid places.
        assert_eq!(late_wakes(&edges, &now, &mark), (1, 1));
    }

    #[test]
    fn a_mark_cannot_span_route_changes_or_a_reopened_input_with_the_same_name() {
        let e = ps3300_midi::Engine::start(ps3300_midi::EngineConfig {
            midi_enabled: false,
            ..Default::default()
        });
        let (a, _) = HubInput::synthetic("lab", 0, 8000);
        let (b, _) = HubInput::synthetic("lab", 0, 8000);
        let mark = Mark {
            when: Instant::now(),
            route: 1,
            input: Some(Arc::downgrade(&a)),
            audio: a.stats(),
            midi: e.tick_lateness(),
        };
        assert!(mark.matches(1, Some(&a)));
        assert!(!mark.matches(2, Some(&a)));
        assert!(!mark.matches(1, Some(&b)));
        assert!(!mark.matches(1, None));
        drop(a);
        assert!(mark.input.unwrap().upgrade().is_none());
        e.shutdown();
    }
}
