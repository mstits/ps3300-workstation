//! Window controls over explore_region. Only the explicit Play action starts a job.
use super::*;
use ps3300_mcp::{Ps3300McpServer, region_tools::LabPlan};
use serde_json::Value;

type Reply = Result<Value, String>;

/// Atlas IDs are unique inside a store. Also require the reported run and
/// point number so a stale or replaced file cannot substitute a nearby sound.
#[derive(Clone)]
pub(super) struct MeasuredRun {
    pub(super) region: String,
    pub(super) key: u8,
    started: u64,
    ids: std::collections::BTreeMap<u32, String>,
}

impl MeasuredRun {
    fn from_report(report: &Value, key: u8) -> Option<Self> {
        let points = report["points"].as_array()?;
        if !(1..=12).contains(&points.len()) || report["stored"].as_u64()? != points.len() as u64 {
            return None;
        }
        let mut ids = std::collections::BTreeMap::new();
        for point in points {
            let take = u32::try_from(point["take"].as_u64()?).ok()?;
            let id = point["id"].as_str()?;
            if !(1..=12).contains(&take)
                || id.is_empty()
                || ids.values().any(|old| old == id)
                || ids.insert(take, id.to_owned()).is_some()
            {
                return None;
            }
        }
        Some(Self {
            region: report["region"].as_str()?.to_owned(),
            key,
            started: report["run_started_unix_ms"].as_u64()?,
            ids,
        })
    }

    pub(super) fn matches(&self, entry: &AtlasEntry) -> bool {
        entry.explored.as_ref().is_some_and(|point| {
            point.run_started_unix_ms == self.started
                && point.key == self.key
                && point.region == self.region
                && self.ids.get(&point.take) == Some(&entry.id)
        })
    }

    /// Compare measured values only. A missing first take leaves the run
    /// without a reference, even when another run used the same controls.
    pub(super) fn change(&self, first: &AtlasEntry, other: &AtlasEntry) -> Option<(f32, f32)> {
        let a = first.explored.as_ref()?;
        let b = other.explored.as_ref()?;
        if !self.matches(first)
            || !self.matches(other)
            || a.take != 1
            || b.take == 1
            || first.unit != other.unit
            || a.hold_ms != b.hold_ms
            || a.descriptors.verdict != "ok"
            || b.descriptors.verdict != "ok"
            || source_unit(a).is_none()
            || source_unit(a) != source_unit(b)
        {
            return None;
        }
        let hz = b.descriptors.centroid_hz? - a.descriptors.centroid_hz?;
        let ms = b.descriptors.attack_ms? - a.descriptors.attack_ms?;
        (hz.is_finite() && ms.is_finite()).then_some((hz, ms))
    }

    pub(super) fn count(&self) -> usize {
        self.ids.len()
    }
}

pub(super) struct Sweep {
    panel: u8,
    key: u8,
    count: u32,
    rounding_accepted: bool,
    review: Option<(LabPlan, Value)>,
    waiting: Option<(Option<LabPlan>, Receiver<Reply>)>,
    running: Option<String>,
    message: String,
    stored: Option<MeasuredRun>,
}

impl Default for Sweep {
    fn default() -> Self {
        Self {
            panel: 1,
            key: 60,
            count: 4,
            rounding_accepted: false,
            review: None,
            waiting: None,
            running: None,
            message: String::new(),
            stored: None,
        }
    }
}

impl Sweep {
    pub(super) fn playing(&self) -> bool {
        self.running.is_some() || matches!(self.waiting, Some((None, _)))
    }

    fn poll(&mut self, server: Option<&Ps3300McpServer>, ctx: &egui::Context) {
        if let Some((_, rx)) = &self.waiting {
            let reply = match rx.try_recv() {
                Ok(v) => v,
                Err(mpsc::TryRecvError::Disconnected) => Err("Measurement service stopped.".into()),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    return;
                }
            };
            let (plan, _) = self.waiting.take().unwrap();
            match (plan, reply) {
                (_, Err(why)) => self.message = why,
                (Some(p), Ok(v)) => self.review = Some((p, v)),
                (None, Ok(v)) => self.running = v["job_id"].as_str().map(str::to_owned),
            }
        }
        let Some(id) = self.running.as_deref() else {
            return;
        };
        let Some(job) = server.and_then(|s| s.job_json(id)) else {
            self.message = "The app lost track of this run. See Monitor for what is playing, then try again.".into();
            self.running = None;
            return;
        };
        if matches!(job["state"].as_str(), Some("running" | "cancelling")) {
            ctx.request_repaint_after(Duration::from_millis(150));
            self.message = format!(
                "{}   •   {} stored",
                job["live"]["note"].as_str().unwrap_or("Waiting"),
                job["live"]["stored"].as_u64().unwrap_or(0)
            );
            return;
        }
        self.running = None;
        let c = &job["result"]["content"];
        let parsed: Option<Value> = c.as_str().and_then(|s| serde_json::from_str(s).ok());
        let report = parsed.as_ref().unwrap_or(c);
        let n = report["stored"].as_u64().unwrap_or(0);
        self.stored = MeasuredRun::from_report(report, self.key);
        self.message = format!(
            "{n} takes stored. {}",
            report["live_patch"]
                .as_str()
                .or_else(|| job["reason"].as_str())
                .or_else(|| c.as_str())
                .unwrap_or("Review the panel.")
        );
        if n > 0 && self.stored.is_none() {
            self.message
                .push_str("\nTake IDs unavailable. Reload the full Sound map to browse.");
        }
        if let Some(reason) = report["stopped"]
            .as_str()
            .or_else(|| report["not_stored"][0]["error"].as_str())
        {
            let count = report["not_stored"].as_array().map_or(0, Vec::len);
            if count > 0 {
                self.message.push_str(&format!("\n{count} skipped. "));
            } else {
                self.message.push('\n');
            }
            self.message.push_str(reason.trim_end_matches(" Nothing was measured."));
        }
    }

    #[cfg(test)]
    pub(super) fn test_message(&mut self, message: &str) {
        self.message = message.into();
    }

    fn submit(&mut self, server: &Ps3300McpServer, rt: tokio::runtime::Handle) {
        let accepted = std::mem::take(&mut self.rounding_accepted);
        if self.review.as_ref().is_some_and(|(_, v)| v["may_round"] == true) && !accepted {
            self.message = "Review possible rounding before starting.".into();
            return;
        }
        let reviewed = self.review.take();
        let plan = match reviewed.as_ref() {
            Some((p, _)) => p.clone(),
            None => match LabPlan::new(server, self.panel, self.key, self.count) {
                Ok(p) => p,
                Err(e) => {
                    self.message = e;
                    return;
                }
            },
        };
        let (tx, rx) = mpsc::channel();
        let dry = reviewed.is_none();
        self.waiting = Some((dry.then(|| plan.clone()), rx));
        self.stored = None;
        self.message.clear();
        let s = server.clone();
        rt.spawn(async move {
            let result = if dry {
                plan.review(&s).await
            } else {
                plan.start(&s).await
            };
            let _ = tx.send(result);
        });
    }
}

impl Ps3300App {
    pub(in crate::app) fn stop_lab_on_close(&mut self) {
        if self.lab.sweep.playing() || self.lab.tracker.active() {
            self.panic();
        }
    }

    pub(super) fn show_measure(&mut self, ui: &mut Ui) {
        let blocked = self.comparing()
            || self.slot_write.is_some()
            || self.recorder.busy()
            || self.recorder.going().is_some();
        let sweep = &mut self.lab.sweep;
        if !sweep.playing() {
            ui.colored_label(VFD_CYAN, "PSU-3301   /   MEASURE A REGION");
            ui.label("Explore cutoff and attack around the current sound. Each take plays one key for 900 ms.");
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
        let input = self.hub.input(ps3300_audio::Role::Synth);
        self.lab.monitor.show_input(ui, input.as_ref());
        let live = input.as_ref().is_some_and(|i| i.is_live());
        if sweep.playing() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(if sweep.message.is_empty() {
                    "Starting measurement…"
                } else {
                    &sweep.message
                });
            });
            ui.label("Keep the keyboard clear. Stopping may leave the last variation live. Use Undo to return.");
            return;
        }
        if sweep.waiting.is_some() {
            ui.spinner();
            ui.label("Checking the plan…");
            return;
        }
        let old = (sweep.panel, sweep.key, sweep.count);
        ui.horizontal(|ui| {
            for (i, name) in UNITS.iter().enumerate() {
                ui.selectable_value(&mut sweep.panel, i as u8 + 1, *name);
            }
        });
        ui.horizontal(|ui| {
            let key = ui.label("MIDI key");
            ui.add(egui::DragValue::new(&mut sweep.key).range(48..=96))
                .labelled_by(key.id);
            let takes = ui.label("Takes");
            ui.add(egui::DragValue::new(&mut sweep.count).range(2..=12))
                .labelled_by(takes.id);
        });
        if let Some((plan, _)) = &sweep.review {
            let reason = match self.guard_server.as_ref() {
                Some(server) => plan.review_invalidated(server),
                None => Some(NOT_RUNNING),
            };
            if let Some(reason) = reason {
                sweep.review = None;
                sweep.message = reason.into();
            }
        }
        if old != (sweep.panel, sweep.key, sweep.count) {
            sweep.review = None;
            sweep.message.clear();
            sweep.stored = None;
        }
        // Keep Stop available even when the audio source disappears.
        // The server also rechecks stream identity at admission.
        let mut allowed = !blocked && live;
        if let Some((_, review)) = &sweep.review {
            ui.monospace(format!(
                "About {:.1} s   /   guard −8 dBFS for 150 ms",
                review["expected_s"].as_f64().unwrap_or_default()
            ));
            ui.label(format!(
                "Notes go to {} only. Other units receive no note-on.",
                UNITS[usize::from(sweep.panel - 1)]
            ));
            if let Some(detail) = review["precision"].as_str() {
                if review["may_round"] == true {
                    ui.colored_label(WARN_ORANGE, detail);
                } else {
                    ui.label(detail);
                }
            }
            ui.label("Planned knob settings on a scale of 0 to 127");
            let key = format!("panel_{}", sweep.panel);
            let raw = |v: &Value, field: &str| {
                (v["knobs"][format!("{key}.{field}")]
                    .as_f64()
                    .unwrap_or_default()
                    * 127.)
                    .round() as i32
            };
            for point in review["points"].as_array().into_iter().flatten() {
                ui.monospace(format!(
                    "{:2}   CUTOFF {:3}     ATTACK {:3}",
                    point["take"],
                    raw(point, "cutoff"),
                    raw(point, "em_attack")
                ));
            }
            if review["fits_governor"] != true {
                allowed = false;
                ui.colored_label(
                    WARN_ORANGE,
                    review["fits_governor"]
                        .as_str()
                        .unwrap_or("The app cannot tell whether there is time for this run. Discard the plan and review it again."),
                );
            }
            ui.label("Release the keys. The run restores the 7-bit controls on completion and adds successful measurements to Sound map.");
        }
        if blocked {
            ui.label("Finish recording, A/B or WRITE first.");
        }
        let label = if sweep
            .review
            .as_ref()
            .is_some_and(|(_, v)| v["may_round"] == true)
        {
            ui.checkbox(&mut sweep.rounding_accepted, "Allow rounding for this run only");
            allowed &= sweep.rounding_accepted;
            "Play and measure"
        } else if sweep.review.is_some() {
            "Play and measure"
        } else {
            "Review plan · silent"
        };
        ui.horizontal(|ui| {
            if ui.add_enabled(allowed, egui::Button::new(label)).clicked() {
                if let (Some(server), Some(rt)) =
                    (&self.guard_server, self.recorder.runtime_handle())
                {
                    sweep.submit(server, rt);
                    ui.ctx().request_repaint();
                } else {
                    sweep.message = NOT_RUNNING.into();
                }
            }
            if sweep.review.is_some() && ui.button("Discard plan").clicked() {
                sweep.rounding_accepted = false;
                sweep.review = None;
            }
        });
        if !sweep.message.is_empty() {
            home_short::label(ui, None, &sweep.message);
        }
        if let Some(run) = &sweep.stored
            && ui.button("View measured takes").clicked()
        {
            let selected = run.clone();
            self.lab.open_run(selected);
        }
    }

    pub(in crate::app) fn poll_sweep(&mut self, ctx: &egui::Context) {
        self.lab.tracker.poll(ctx);
        self.lab.sweep.poll(self.guard_server.as_ref(), ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::atlas::{Descriptors, Explored};
    use serde_json::json;

    #[test]
    fn active_lab_sweep_shows_stop_and_disables_navigation() {
        super::super::tests::check_active_window(Page::Measure, |lab, rx| {
            lab.sweep.waiting = Some((None, rx));
        });
    }

    fn entry(take: u32) -> AtlasEntry {
        let point = Explored {
            region: "LabLeft".into(),
            run_started_unix_ms: 42,
            take,
            key: 60,
            hold_ms: 900,
            moved: [("panel_1.cutoff".to_owned(), 0.5)].into(),
            descriptors: Descriptors {
                verdict: "ok".into(),
                centroid_hz: Some(800. + 100. * take as f32),
                attack_ms: Some(60. - take as f32),
                ..Default::default()
            },
        };
        let mut e =
            AtlasEntry::explored(point, "test", SemanticPatch::default(), None, [None; 3], 1)
                .unwrap();
        e.id = format!("id-{take}");
        e
    }

    fn report() -> Value {
        json!({
            "stored": 2, "region": "LabLeft", "run_started_unix_ms": 42,
            "points": [{"take": 1, "id": "id-1"}, {"take": 3, "id": "id-3"}],
            "not_stored": [{"take": 2}]
        })
    }

    #[test]
    fn partial_runs_compare_only_the_two_recorded_takes_in_this_run() {
        let run = MeasuredRun::from_report(&report(), 60).unwrap();
        let first = entry(1);
        let mut other = entry(3);
        assert_eq!(run.change(&first, &other), Some((200., -2.)));
        assert!(!run.matches(&entry(2)));
        other.explored.as_mut().unwrap().hold_ms += 1;
        assert_eq!(run.change(&first, &other), None);
        other = entry(3);
        other.explored.as_mut().unwrap().descriptors.centroid_hz = None;
        assert_eq!(run.change(&first, &other), None);
        for mutate in [
            |x: &mut Explored| x.run_started_unix_ms += 1,
            |x: &mut Explored| x.region.push_str("Extra"),
            |x: &mut Explored| x.key += 12,
            |x: &mut Explored| x.take = 1,
        ] {
            let mut wrong = entry(3);
            mutate(wrong.explored.as_mut().unwrap());
            assert!(!run.matches(&wrong));
        }
    }

    #[test]
    fn incomplete_or_ambiguous_ids_do_not_open_a_broader_search() {
        for bad in [
            json!({"take": 1, "id": "id-3"}),
            json!({"take": 3, "id": "id-1"}),
            json!({"take": 3}),
            json!({"take": 3, "id": ""}),
        ] {
            let mut reply = report();
            reply["points"][1] = bad;
            assert!(MeasuredRun::from_report(&reply, 60).is_none());
        }
        let mut reply = report();
        reply["stored"] = json!(3);
        assert!(MeasuredRun::from_report(&reply, 60).is_none());
    }

    #[test]
    fn view_measured_takes_replaces_a_pending_read_and_lists_all_twelve() {
        let dir = std::env::temp_dir().join(format!("ps3300-run-map-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let store = AtlasStore::new(Some(dir.clone()));
        let mut lab = Lab::default();
        lab.bind_atlas(store.clone());
        lab.filter = "unrelated".into();
        let (tx, rx) = mpsc::channel();
        lab.pending = Some(rx);
        let mut points = Vec::new();
        for take in 1..=12 {
            let mut e = entry(take);
            store.append(None, &mut e, 100 + u64::from(take)).unwrap();
            points.push(json!({"take": take, "id": e.id}));
        }
        let mut decoy = entry(1);
        decoy.explored.as_mut().unwrap().run_started_unix_ms = 41;
        store.append(None, &mut decoy, 999).unwrap();
        let reply =
            json!({"stored": 12, "points": points, "region": "LabLeft", "run_started_unix_ms": 42});
        lab.open_run(MeasuredRun::from_report(&reply, 60).unwrap());
        assert!(tx.send(Ok(AtlasRead::default())).is_err());
        let deadline = Instant::now() + Duration::from_secs(3);
        while lab.pending.is_some() && Instant::now() < deadline {
            lab.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
        std::fs::remove_dir_all(dir).unwrap();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| lab.map(ui));
        output.textures_delta.clear();
        assert_eq!(lab.cache.total, 12, "{:?}", lab.error);
        assert_eq!(lab.cache.nearest.len(), 12);
        assert!(lab.cache.nearest.iter().all(|e| e.id != decoy.id));
        assert_eq!(lab.filter, "unrelated");
        assert!(lab.source.is_none());
    }
}
